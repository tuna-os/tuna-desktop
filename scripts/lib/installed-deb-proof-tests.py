#!/usr/bin/env python3
"""Unit-only controlled-tool/source policies; not package lifecycle evidence.

Genuine archive/native ELF checks live in transition-package-policy-tests.py.
"""
import importlib.util
import json
import os
import shutil
from pathlib import Path
import subprocess
import tempfile
import unittest
import io
from types import SimpleNamespace
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location('installed', ROOT / 'scripts/lib/installed-deb-proof.py')
M = importlib.util.module_from_spec(spec)
spec.loader.exec_module(M)


class InstalledPolicy(unittest.TestCase):
    def process_case(self, inode=20, replacement=None, changed_field=None):
        original = {'sha256': 'a' * 64, 'dev': 1, 'ino': 20, 'size': 100}
        executed = SimpleNamespace(st_dev=1, st_ino=inode, st_size=100,
                                   st_uid=0, st_mode=0o100755, st_mtime_ns=10, st_ctime_ns=11)
        current = SimpleNamespace(**vars(executed))
        if replacement is not None:
            current.st_ino = replacement
        tail = ['S', '1'] + ['0'] * 17 + ['123'] + ['0'] * 4
        reads = {'stat': 0, 'status': 0}
        def text(path, *args, **kwargs):
            key = path.name
            reads[key] += 1
            if key == 'stat':
                after = tail[:]
                if reads[key] == 2 and changed_field in ('start', 'parent'):
                    after[19 if changed_field == 'start' else 1] = '999'
                return '99 (tuna-compositor) ' + ' '.join(after)
            if key == 'status':
                uid = 999 if reads[key] == 2 and changed_field == 'uid' else 1000
                return 'Uid:\t' + '\t'.join([str(uid)] * 4) + '\n'
            raise AssertionError('unexpected process read')
        links = ['/usr/bin/tuna-compositor'] * 2
        if changed_field == 'exe':
            links[1] = '/usr/bin/replaced'
        with patch.object(Path, 'read_text', text), patch.object(os, 'getuid', return_value=1000), \
             patch.object(os, 'readlink', side_effect=links), patch.object(os, 'open', return_value=50) as opened, \
             patch.object(os, 'fstat', return_value=executed), patch.object(os, 'stat', return_value=current), \
             patch.object(os, 'close') as closed, patch.object(M, 'digest', return_value=original) as digest:
            try:
                return M.process(99, 'tuna-compositor', {'tuna-compositor': original})
            finally:
                opened.assert_called_once_with(Path('/proc/99/exe'), os.O_RDONLY | os.O_NONBLOCK | os.O_CLOEXEC)
                closed.assert_called_once_with(50)
                if inode != original['ino']:
                    digest.assert_not_called()

    def test_original_actual_executable_fd_bound_to_preflight_inode(self):
        self.assertEqual(self.process_case()['binary']['ino'], 20)

    def test_same_path_hash_different_executed_inode_rejected(self):
        with self.assertRaisesRegex(ValueError, 'executed-file-identity'):
            self.process_case(inode=21)

    def test_original_executable_replaced_during_observation_rejected(self):
        with self.assertRaisesRegex(ValueError, 'executed-file-replaced'):
            self.process_case(replacement=21)

    def test_post_hash_uid_start_parent_and_exe_change_rejected(self):
        for field in ('uid', 'start', 'parent', 'exe'):
            with self.subTest(field=field), self.assertRaisesRegex(ValueError, 'process-replaced'):
                self.process_case(changed_field=field)

    def test_bounded_command_nonzero(self):
        with self.assertRaises(subprocess.CalledProcessError):
            M.run(['/bin/sh', '-c', 'printf private; exit 9'])

    def test_bounded_command_noise(self):
        with self.assertRaisesRegex(ValueError, 'command-output-limit'):
            M.run(['/usr/bin/python3', '-c', 'print("x"*65537)'])

    def test_override_refused_before_package_commands(self):
        with patch.object(os, 'getuid', return_value=1000), patch.dict(os.environ, {'TUNA_SHELL_BIN': '/tmp/wrong'}), patch.object(M, 'run') as run:
            with self.assertRaisesRegex(ValueError, 'route-override'):
                M.preflight()
            run.assert_not_called()

    def test_uid_zero_refused(self):
        with patch.object(os, 'getuid', return_value=0), patch.object(M, 'run') as run:
            with self.assertRaises(ValueError):
                M.preflight()
            run.assert_not_called()

    def test_pid_bool_refused(self):
        with self.assertRaisesRegex(ValueError, 'pid-type'):
            M.process(True, 'tuna-compositor', {})

    def test_unowned_library_fatal(self):
        with patch.object(M, 'run', side_effect=subprocess.CalledProcessError(1, ['dpkg-query'])):
            with self.assertRaisesRegex(ValueError, 'unowned-library'):
                M.owner('/usr/lib/fixture.so')

    def test_receipt_bound(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / 'receipt'
            path.write_bytes(b' ' * (1024 * 1024 + 1))
            with self.assertRaisesRegex(ValueError, 'receipt-limit'):
                M.bounded_json(path)

    def test_distro_scale_library_hashes_within_file_bound(self):
        # libLLVM.so.20.1 is 143,545,784 root-owned bytes and is mapped by the
        # GTK shell via Mesa; the bound must admit current distro LLVM scale.
        size = 143545784
        status = SimpleNamespace(st_dev=1, st_ino=99, st_uid=0, st_mode=0o100644,
                                 st_size=size, st_mtime_ns=10, st_ctime_ns=11)
        remaining = [size]
        def fake_read(fd, count):
            chunk = min(count, remaining[0], 65536)
            if chunk <= 0:
                return b''
            remaining[0] -= chunk
            return b'\0' * chunk
        with patch.object(os, 'open', return_value=50), patch.object(os, 'fstat', return_value=status), \
             patch.object(os, 'stat', return_value=status), patch.object(os, 'read', side_effect=fake_read), \
             patch.object(os, 'close'):
            result = M.digest('/usr/lib/x86_64-linux-gnu/libLLVM.so.21.1')
        self.assertEqual(result['size'], size)

    def test_mapped_inode_mismatch_rejected_before_hashing(self):
        maps = '1-2 r-xp 0 01:01 3 /usr/lib/libgtk-4.so.1\n'
        with patch('builtins.open', return_value=io.BytesIO(maps.encode())), patch.object(Path, 'resolve', lambda p, **_: p), patch.object(os, 'stat', return_value=SimpleNamespace(st_dev=257, st_ino=4)), patch.object(M, 'digest') as digest:
            with self.assertRaisesRegex(ValueError, 'mapped-file-identity'):
                M.libraries(100)
            digest.assert_not_called()

    def test_unpacked_usr_local_library_cannot_qualify(self):
        maps = '1-2 r-xp 0 01:01 3 /usr/local/lib/libgtk4-layer-shell.so.0\n'
        with patch('builtins.open', return_value=io.BytesIO(maps.encode())):
            with self.assertRaisesRegex(ValueError, 'foreign-loaded-library'):
                M.libraries(100)

    def test_companion_wrong_commit_refused(self):
        def command(args):
            if args == ['dpkg', '--verify', 'tuna-desktop']:
                return ''
            if args[0] == 'git':
                return 'a' * 40
            if args[0].startswith(('/usr/bin/tuna-', '/usr/bin/runa-')):
                return Path(args[0]).name + ' 0.1.0'
            return '0.1.0'
        with patch.object(os, 'getuid', return_value=1000), patch.dict(os.environ, {}, clear=True), patch.object(Path, 'read_text', return_value='ID=ubuntu\nVERSION_ID="26.04"\n'), patch.object(M, 'run', side_effect=command), patch.object(M, 'owner', return_value={'name': 'tuna-desktop', 'version': '0.1.0'}), patch.object(M, 'digest', return_value={'sha256': '0' * 64}), patch.object(M, 'bounded_json', return_value={'commit': 'b' * 40, 'pr_head': 'c' * 40, 'files': {'icon-probe': '0' * 64, 'shortcut-inhibit-client': '0' * 64, 'tuna-bell-client': '0' * 64}}):
            with self.assertRaisesRegex(ValueError, 'companion-source-contract'):
                M.preflight()

    def _preflight_with(self, deb_version, reported, companion=None):
        if companion is None:
            companion = {'commit': 'b' * 40, 'pr_head': None, 'files': {'icon-probe': '0' * 64, 'shortcut-inhibit-client': '0' * 64, 'tuna-bell-client': '0' * 64}}
        def command(args):
            if args == ['dpkg', '--verify', 'tuna-desktop']:
                return ''
            if args[0] == 'git':
                return 'a' * 40
            if args[0].startswith(('/usr/bin/tuna-', '/usr/bin/runa-')):
                return Path(args[0]).name + ' ' + reported
            return deb_version
        with patch.object(os, 'getuid', return_value=1000), patch.dict(os.environ, {}, clear=True), patch.object(Path, 'read_text', return_value='ID=ubuntu\nVERSION_ID="26.04"\n'), patch.object(M, 'run', side_effect=command), patch.object(M, 'owner', return_value={'name': 'tuna-desktop', 'version': deb_version}), patch.object(M, 'digest', return_value={'sha256': '0' * 64}), patch.object(M, 'bounded_json', return_value=companion):
            return M.preflight()

    def test_companion_merge_source_and_pr_head_are_retained_separately(self):
        for pr_head in (None, 'b' * 40):
            companion = {'commit': 'a' * 40, 'pr_head': pr_head, 'files': {'icon-probe': '0' * 64, 'shortcut-inhibit-client': '0' * 64, 'tuna-bell-client': '0' * 64}}
            with self.subTest(pr_head=pr_head):
                result = self._preflight_with('0.1.0', '0.1.0', companion)
                self.assertEqual(result['companions'], companion)

    def test_companion_missing_or_malformed_pr_head_is_refused(self):
        base = {'commit': 'a' * 40, 'files': {'icon-probe': '0' * 64, 'shortcut-inhibit-client': '0' * 64, 'tuna-bell-client': '0' * 64}}
        for companion in [base] + [dict(base, pr_head=head) for head in ('', 'z' * 40, 'a' * 39, 123, True)]:
            with self.subTest(companion=companion), self.assertRaisesRegex(ValueError, 'companion-source-contract'):
                self._preflight_with('0.1.0', '0.1.0', companion)

    def test_prerelease_package_accepts_semver_binaries(self):
        # 1.0.0~beta.1 is the Debian form of the binaries' 1.0.0-beta.1; the
        # binary contract passes and the next check (companions) decides.
        with self.assertRaisesRegex(ValueError, 'companion-source-contract'):
            self._preflight_with('1.0.0~beta.1', '1.0.0-beta.1')

    def test_prerelease_package_rejects_mismatched_binaries(self):
        for reported in ('1.0.0~beta.1', '1.0.0', '1.0.0-beta.2'):
            with self.subTest(reported=reported), self.assertRaisesRegex(ValueError, 'installed-binary-contract'):
                self._preflight_with('1.0.0~beta.1', reported)

    def test_original_session_and_replacement_contract(self):
        base = {'files': {}}
        compositor = {'pid': 100, 'exe': '/usr/bin/tuna-compositor'}
        shell = {'pid': 101, 'parent': 100}
        sockets = {n: {'pid': 100} for n in ('owned', 'tuna-owned.control')}
        previous = {'compositor': compositor, 'shell': shell, 'sockets': sockets}
        def proc(pid, *_):
            return compositor if pid == 100 else shell
        with patch.object(M, 'process', side_effect=proc), patch.object(Path, 'read_text', return_value='101'), patch.object(os, 'readlink', return_value='/usr/bin/tuna-shell-gtk'), patch.object(M, 'peer', return_value={'pid': 100}), patch.object(M, 'libraries', return_value=[]), patch.dict(os.environ, {'XDG_RUNTIME_DIR': '/tmp/owned'}):
            self.assertEqual(M.observe(100, 'owned', base, previous)['shell'], shell)
            with self.assertRaisesRegex(ValueError, 'shell-replacement-contract'):
                M.observe(100, 'owned', base, previous, replacement=True)
            old = dict(previous, compositor={'pid': 99})
            with self.assertRaisesRegex(ValueError, 'original-session-replaced'):
                M.observe(100, 'owned', base, old)
            shell['pid'] = 102
            with patch.object(M, 'process', side_effect=lambda pid, *_: compositor if pid == 100 else shell):
                prior = dict(previous, shell={'pid': 101, 'parent': 100})
                with self.assertRaisesRegex(ValueError, 'shell-replacement-contract'):
                    M.observe(100, 'owned', base, prior)
                self.assertEqual(M.observe(100, 'owned', base, prior, True)['shell']['pid'], 102)


def copy_shipped_icons(destination):
    # Local worktrees may use a group-writable checkout umask. Build an
    # immutable fixture payload with the same bytes/symlinks as the CI source.
    shutil.copytree(ROOT / 'share/tuna-desktop/icons', destination, symlinks=True)
    for path in destination.rglob('*'):
        if path.is_file() and not path.is_symlink():
            path.chmod(path.stat().st_mode & ~0o022)


class PackagePolicy(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.dir = Path(self.tmp.name)
        self.tools = self.dir / 'tools'
        self.tools.mkdir()
        self.stage = self.dir / 'stage'
        self.stage.mkdir()
        for name in (*M.BINS, 'tuna-identityd', 'tuna-clouddrive', 'tuna-assisted', 'tuna-assist-app', 'tuna-transfer-app'):
            p = self.stage / 'usr/bin' / name
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_text('#!/bin/sh\nprintf "%s\\n" "' + name + ' 0.1.0"\n')
            p.chmod(0o755)
        # The policy sees actual tar streams and real bridge bytes, even though
        # the executable/loader/package commands here remain unit-test doubles.
        # tuna-rename: keep-begin
        for installed, source in (
                ('usr/share/wayland-sessions/tuna.desktop', 'share/wayland-sessions/tuna.desktop'),
                ('usr/share/wayland-sessions/roost.desktop', 'share/compat/wayland-sessions/roost.desktop'),
                ('usr/lib/systemd/user/tuna-session.target', 'share/systemd/user/tuna-session.target'),
                ('usr/lib/systemd/user/tuna-greeter.service', 'share/systemd/user/tuna-greeter.service'),
                ('usr/share/tuna-desktop/greeter/gnome-login.session.conf', 'share/greeter/gnome-login.session.conf'),
                ('usr/lib/systemd/user/tuna-initial-setup.service', 'share/systemd/user/tuna-initial-setup.service'),
                ('usr/share/tuna-desktop/initial-setup/gnome-initial-setup.conf',
                 'share/initial-setup/gnome-initial-setup.conf'),
                ('usr/lib/systemd/user/tuna-identityd.service', 'share/systemd/user/tuna-identityd.service'),
                ('usr/share/dbus-1/services/org.tunaos.Identity1.service',
                 'share/dbus-1/services/org.tunaos.Identity1.service'),
                ('usr/lib/systemd/user/tuna-assisted.service', 'share/systemd/user/tuna-assisted.service'),
                ('usr/share/dbus-1/services/org.tunaos.Assist1.service',
                 'share/dbus-1/services/org.tunaos.Assist1.service'),
                ('usr/share/applications/org.tunaos.AssistApp.desktop', 'share/applications/org.tunaos.AssistApp.desktop'),
                ('usr/share/applications/org.tunaos.TransferApp.desktop', 'share/applications/org.tunaos.TransferApp.desktop'),
                ('usr/share/icons/hicolor/scalable/apps/org.tunaos.TransferApp.svg',
                 'share/icons/hicolor/scalable/apps/org.tunaos.TransferApp.svg'),
                ('usr/lib/systemd/user/tuna-clouddrive.service', 'share/systemd/user/tuna-clouddrive.service'),
                ('usr/share/applications/org.tuna.CloudDrive.desktop', 'share/applications/org.tuna.CloudDrive.desktop'),
                ('usr/share/applications/org.tuna.CloudDrive.Open.desktop',
                 'share/applications/org.tuna.CloudDrive.Open.desktop'),
                ('usr/share/mime/packages/org.tuna.CloudDrive.xml', 'share/mime/packages/org.tuna.CloudDrive.xml'),
                ('usr/share/gnome-shell/search-providers/org.tuna.CloudDrive.search-provider.ini',
                 'share/gnome-shell/search-providers/org.tuna.CloudDrive.search-provider.ini'),
                # 3f: the placeholders example ships as documentation, and
                # scripts/tuna-release installs it at this path.
                ('usr/share/tuna-desktop/examples/tuna-clouddrive/placeholders.conf',
                 'share/systemd/user/tuna-clouddrive.service.d-example/placeholders.conf'),
                ('usr/share/glib-2.0/schemas/org.tuna.shell.gschema.xml',
                 'share/glib-2.0/schemas/org.tuna.shell.gschema.xml'),
                ('usr/share/gnome-control-center/keybindings/50-tuna-shell.xml',
                 'share/gnome-control-center/keybindings/50-tuna-shell.xml'),
                ('usr/share/switchblade/providers.d/tuna-desktop.toml',
                 'share/switchblade/providers.d/tuna-desktop.toml'),
                ('usr/share/nautilus-python/extensions/tuna-clouddrive.py',
                 'share/nautilus-python/extensions/tuna-clouddrive.py'),
                ('usr/share/glib-2.0/schemas/org.tuna.dictation.gschema.xml',
                 'share/glib-2.0/schemas/org.tuna.dictation.gschema.xml'),
                ('usr/share/ibus/component/tuna-dictation.xml', 'share/ibus/component/tuna-dictation.xml'),
                ('usr/share/applications/org.tuna.Extensions.desktop', 'share/applications/org.tuna.Extensions.desktop'),
                ('usr/share/icons/hicolor/scalable/apps/org.tuna.Extensions.svg',
                 'share/icons/hicolor/scalable/apps/org.tuna.Extensions.svg'),
                ('etc/pam.d/tuna-lock', 'share/pam.d/tuna-lock'),
                ('etc/pam.d/tuna-lock-fingerprint', 'share/pam.d/tuna-lock-fingerprint'),
                ('etc/pam.d/roost-lock', 'share/compat/pam.d/roost-lock')):
            p = self.stage / installed
            p.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT / source, p)
            p.chmod(0o644)
        # tuna-rename: keep-end
        helper = self.stage / 'usr/libexec/tuna-geoclue-agent-policy'
        helper.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(ROOT / 'packaging/marlin/tuna-geoclue-agent-policy', helper)
        helper.chmod(0o755)
        # Logging in with a security key (docs/login-passkeys.md).
        for installed, source, mode in (
                ('usr/libexec/tuna-login-passkeys', None, 0o755),
                ('usr/lib/pam.d/gdm-passkey', 'share/pam.d/gdm-passkey', 0o644),
                ('usr/share/polkit-1/actions/org.tuna.LoginPasskeys.policy',
                 'share/polkit-1/actions/org.tuna.LoginPasskeys.policy', 0o644),
                ('etc/shadow-maint/userdel-post.d/50-tuna-login-passkeys',
                 'share/shadow-maint/userdel-post.d/50-tuna-login-passkeys', 0o755)):
            path = self.stage / installed
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text((ROOT / source).read_text() if source else '#!/bin/sh\nexit 0\n')
            path.chmod(mode)
        # Tuna Settings' entry, which runa/setup fetches; no network here.
        settings = self.stage / 'usr/share/applications/org.tunaos.Settings.desktop'
        settings.write_text('[Desktop Entry]\nType=Application\nName=Settings\nExec=tuna-settings\nIcon=org.gnome.Settings\n')
        settings.chmod(0o644)
        # And what polkit asks for its Disk Encryption page.
        policy = self.stage / 'usr/share/polkit-1/actions/org.tunaos.settings.disk.policy'
        policy.parent.mkdir(parents=True, exist_ok=True)
        policy.write_text('<policyconfig/>\n')
        policy.chmod(0o644)
        # The opt-in dictation engine (#1915) that the IBus component execs.
        engine = self.stage / 'usr/libexec/tuna-dictation-engine'
        engine.write_text('#!/bin/sh\nexit 0\n')
        engine.chmod(0o755)
        # The compressor for built-in speakers that Runa has PipeWire load.
        plugin = self.stage / 'usr/libexec/tuna-audio/libtuna_speaker_dsp.so'
        plugin.parent.mkdir()
        plugin.write_bytes(b'')
        plugin.chmod(0o755)
        # Noise cancellation for microphones, its model beside it.
        plugin = plugin.with_name('libtuna_mic_dsp.so')
        plugin.write_bytes(b'')
        plugin.chmod(0o755)
        for name in ('dpdfnet2_48khz_hr.f32', 'dpdfnet2_48khz_hr.f32.LICENSE'):
            plugin.with_name(name).write_text(name)
            plugin.with_name(name).chmod(0o644)
        # Use the real shipped private theme and its integrity manifest rather
        # than bypassing asset admission in these controlled package fixtures.
        copy_shipped_icons(self.stage / 'usr/share/tuna-desktop/icons')
        for directory in self.stage.rglob('*'):
            if directory.is_dir() and not directory.is_symlink():
                directory.chmod(0o755)
        self.env = dict(os.environ, PATH=str(self.tools) + ':' + os.environ['PATH'], FIXTURE=str(self.stage))
        self.tool('dpkg-deb', '''case "$1" in
-c) find "$FIXTURE" -mindepth 1 | while read -r path; do echo "-rwxr-xr-x $path"; done ;;
-f) case "$3" in Version) echo 0.1.0 ;; Depends) echo 'libgtk4-layer-shell0 (>= 1.1), libgtk-4-1 (>= 4.14), libadwaita-1-0 (>= 1.4), libgweather-4-0t64 (>= 4.4) | libgweather-4-0 (>= 4.4), libpam0g, libvulkan1, mesa-vulkan-drivers, gsettings-desktop-schemas, gnome-settings-daemon-common, python3, colord, gnome-color-manager' ;; Recommends) echo 'geoclue-2.0, ibus, gstreamer1.0-tools, fuse3' ;; Replaces|Conflicts|Provides) echo roost ;; esac ;;  # tuna-rename: keep
-x) cp -pR "$FIXTURE/." "$3/" ;;
--ctrl-tarfile) tar --owner=0 --group=0 -C "$FIXTURE" -cf - ./conffiles ;;
--fsys-tarfile) tar --owner=0 --group=0 -C "$FIXTURE" -cf - ./usr ./etc ;;
esac''')
        (self.stage / 'conffiles').write_text('/etc/pam.d/tuna-lock\n/etc/pam.d/tuna-lock-fingerprint\n/etc/pam.d/roost-lock\n/etc/shadow-maint/userdel-post.d/50-tuna-login-passkeys\n')  # tuna-rename: keep
        (self.stage / 'conffiles').chmod(0o644)
        self.tool('ldd', 'echo "libc.so.6 => /lib/libc.so.6 (0)"')
        self.tool('desktop-file-validate', 'exit 0')

    def tool(self, name, body):
        path = self.tools / name
        path.write_text('#!/bin/sh\nset -eu\n' + body + '\n')
        path.chmod(0o755)

    def check(self):
        return subprocess.run(['sh', str(ROOT / 'scripts/check-release-package'), 'controlled.deb'], env=self.env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=10).returncode

    def test_missing_settings_launcher_rejected(self):
        (self.stage / 'usr/share/applications/org.tunaos.Settings.desktop').unlink()
        self.assertNotEqual(self.check(), 0)

    def test_positive_controlled_tool_policy(self):
        self.assertEqual(self.check(), 0)

    def test_visible_symbolic_launcher_icon_is_rejected(self):
        launcher = self.stage / 'usr/share/applications/org.tuna.Extensions.desktop'
        launcher.write_text(launcher.read_text().replace(
            'Icon=org.tuna.Extensions', 'Icon=application-x-addon-symbolic'))
        self.assertNotEqual(self.check(), 0)

    def test_missing_shipped_cursor_asset_is_rejected(self):
        theme = self.stage / 'usr/share/tuna-desktop/icons/Adwaita'
        manifest = json.loads((theme / 'UPSTREAM.json').read_text())
        entry = next(item for item in manifest['entries'] if item['path'].endswith('.svg'))
        (theme / entry['path']).unlink()
        self.assertNotEqual(self.check(), 0)

    def test_group_writable_shipped_cursor_asset_is_rejected(self):
        theme = self.stage / 'usr/share/tuna-desktop/icons/Adwaita'
        manifest = json.loads((theme / 'UPSTREAM.json').read_text())
        entry = next(item for item in manifest['entries'] if item['path'].endswith('.svg'))
        path = theme / entry['path']
        path.chmod(path.stat().st_mode | 0o020)
        # dpkg-deb extraction preserves archive modes. The mock must do the
        # same under both the CI umask and a group-writable local checkout.
        for mask in (0o022, 0o002):
            with self.subTest(umask=oct(mask)):
                previous = os.umask(mask)
                try:
                    self.assertNotEqual(self.check(), 0)
                finally:
                    os.umask(previous)

    def test_only_retained_legacy_bridge_names_are_admitted(self):
        # Unit policy assertions; the separate genuine package suite establishes
        # original archive behavior with native package/loader dependencies.
        # tuna-rename: keep-begin
        for forbidden in ('usr/bin/roost-session', 'etc/pam.d/roost-extra',
                          'usr/share/wayland-sessions/roost-extra.desktop'):
            with self.subTest(forbidden=forbidden):
                path = self.stage / forbidden
                path.write_text('forbidden\n')
                self.assertNotEqual(self.check(), 0)
                path.unlink()
        for retained in ('usr/share/wayland-sessions/roost.desktop', 'etc/pam.d/roost-lock', 'etc/pam.d/tuna-lock-fingerprint'):
            with self.subTest(missing=retained):
                path = self.stage / retained
                original = path.read_bytes()
                path.unlink()
                self.assertNotEqual(self.check(), 0)
                path.write_bytes(original)
                path.chmod(0o644)
        # tuna-rename: keep-end
        self.assertEqual(self.check(), 0)

    def test_missing_noise_cancellation_model_rejected(self):
        # Without it the plugin quietly uses a weaker one.
        model = self.stage / 'usr/libexec/tuna-audio/dpdfnet2_48khz_hr.f32'
        model.unlink()
        self.assertNotEqual(self.check(), 0)
        model.write_text('model')
        model.chmod(0o644)
        self.assertEqual(self.check(), 0)

    def test_missing_or_invalid_dictation_payload_rejected(self):
        # The package must carry everything the dictation input method needs.
        for shipped in ('usr/libexec/tuna-dictation-engine', 'usr/share/ibus/component/tuna-dictation.xml',
                        'usr/share/glib-2.0/schemas/org.tuna.dictation.gschema.xml'):
            with self.subTest(missing=shipped):
                path = self.stage / shipped
                original, mode = path.read_bytes(), path.stat().st_mode
                path.unlink()
                self.assertNotEqual(self.check(), 0)
                path.write_bytes(original)
                path.chmod(mode)
        engine = self.stage / 'usr/libexec/tuna-dictation-engine'
        engine.chmod(0o644)
        self.assertNotEqual(self.check(), 0)
        engine.chmod(0o755)
        component = self.stage / 'usr/share/ibus/component/tuna-dictation.xml'
        original = component.read_text()
        component.write_text(original.replace('/usr/libexec/tuna-dictation-engine', '/usr/bin/tuna-dictation-engine'))
        self.assertNotEqual(self.check(), 0)
        component.write_text(original)
        self.assertEqual(self.check(), 0)

    def test_missing_or_invalid_identity_daemon_rejected(self):
        daemon = self.stage / 'usr/bin/tuna-identityd'
        original = daemon.read_bytes()
        daemon.unlink()
        self.assertNotEqual(self.check(), 0)
        daemon.write_text('#!/bin/sh\necho "tuna-identityd 0.0.9"\n')
        daemon.chmod(0o755)
        self.assertNotEqual(self.check(), 0)
        daemon.write_bytes(original)
        daemon.chmod(0o644)
        self.assertNotEqual(self.check(), 0)
        daemon.chmod(0o755)
        self.assertEqual(self.check(), 0)

    def test_missing_or_invalid_cloud_drive_service_rejected(self):
        daemon = self.stage / 'usr/bin/tuna-clouddrive'
        unit = self.stage / 'usr/lib/systemd/user/tuna-clouddrive.service'
        for path in (daemon, unit):
            with self.subTest(missing=path.name):
                original, mode = path.read_bytes(), path.stat().st_mode
                path.unlink()
                self.assertNotEqual(self.check(), 0)
                path.write_bytes(original)
                path.chmod(mode)
        daemon.chmod(0o644)
        self.assertNotEqual(self.check(), 0)
        daemon.chmod(0o755)
        for name in ('usr/share/applications/org.tuna.CloudDrive.desktop',
                     'usr/share/gnome-shell/search-providers/org.tuna.CloudDrive.search-provider.ini'):
            with self.subTest(missing=name):
                path = self.stage / name
                original = path.read_bytes()
                path.unlink()
                self.assertNotEqual(self.check(), 0)
                path.write_bytes(original)
                path.chmod(0o644)
        text = unit.read_text()
        for line in ('ExecStart=/usr/bin/tuna-clouddrive', 'BusName=org.tuna.CloudDrive'):
            with self.subTest(wrong=line):
                unit.write_text(text.replace(line + '\n', line + '2\n'))
                self.assertNotEqual(self.check(), 0)
        unit.write_text(text)
        self.assertEqual(self.check(), 0)

    def test_package_that_starts_or_enables_the_cloud_drive_service_rejected(self):
        for name, body in (
                ('usr/share/dbus-1/services/org.tuna.CloudDrive.service',
                 '[D-BUS Service]\nName=org.tuna.CloudDrive\nExec=/usr/bin/tuna-clouddrive\n'),
                ('usr/share/dbus-1/services/other.service',
                 '[D-BUS Service]\nName=org.example.Other\nSystemdService=tuna-clouddrive.service\n'),
                ('usr/lib/systemd/user/graphical-session.target.wants/tuna-clouddrive.service', ''),
                ('usr/lib/systemd/user/tuna-session.target.requires/tuna-clouddrive.service', '')):
            with self.subTest(added=name):
                path = self.stage / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(body)
                self.assertNotEqual(self.check(), 0)
                path.unlink()
        alias = self.stage / 'usr/lib/systemd/user/tuna-drive.service'
        alias.symlink_to('tuna-clouddrive.service')
        self.assertNotEqual(self.check(), 0)
        alias.unlink()
        # A dependency or trigger written inside a unit or drop-in.
        for name in ('usr/lib/systemd/user/tuna-session.target',
                     'usr/lib/systemd/user/tuna-greeter.service',
                     'usr/share/tuna-desktop/greeter/gnome-login.session.conf',
                     'usr/lib/systemd/user/tuna-clouddrive.service'):
            path = self.stage / name
            saved = path.read_text()
            added = ('\n[Install]\nWantedBy=default.target\n',) if name.endswith('clouddrive.service') else (
                '\nWants=tuna-clouddrive.service\n', '\nRequires=tuna-clouddrive.service\n',
                '\nBindsTo=tuna-clouddrive.service\n', '\nUpholds=tuna-clouddrive.service\n',
                '\n Wants = a.service tuna-clouddrive.service b.service\n',
                '\nOnFailure=tuna-clouddrive.service\n', '\nOnSuccess=tuna-clouddrive.service\n')
            for line in added:
                with self.subTest(file=name, line=line):
                    path.write_text(saved + line)
                    self.assertNotEqual(self.check(), 0)
            path.write_text(saved + '\n# Wants=tuna-clouddrive.service\nAfter=tuna-clouddrive.service\n')
            self.assertEqual(self.check(), 0, name)
            path.write_text(saved)
        for name, body in (
                ('usr/lib/systemd/user/x.service.d/drive.conf', '[Unit]\nWants=tuna-clouddrive.service\n'),
                ('usr/lib/systemd/user/x.timer', '[Timer]\nUnit=tuna-clouddrive.service\n'),
                ('usr/lib/systemd/user/tuna-clouddrive.timer', '[Timer]\nOnStartupSec=1\n'),
                ('usr/lib/systemd/user/tuna-clouddrive.socket', '[Socket]\nListenStream=%t/x\n'),
                ('usr/lib/systemd/user/tuna-clouddrive.path', '[Path]\nPathExists=%h\n')):
            with self.subTest(added=name):
                path = self.stage / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(body)
                self.assertNotEqual(self.check(), 0)
                path.unlink()
        self.assertEqual(self.check(), 0)

    def test_the_cloud_drive_files_plugin_must_be_plain_python_data(self):
        # #1979: nautilus-python loads it, so a missing, executable, linked
        # or unparsable copy leaves Files without the cloud file actions.
        plugin = self.stage / 'usr/share/nautilus-python/extensions/tuna-clouddrive.py'
        source = plugin.read_text()
        self.assertEqual(self.check(), 0)
        plugin.chmod(0o755)
        self.assertNotEqual(self.check(), 0)
        plugin.chmod(0o644)
        plugin.write_text('def broken(:\n')
        self.assertNotEqual(self.check(), 0)
        plugin.unlink()
        self.assertNotEqual(self.check(), 0)
        plugin.symlink_to('other.py')
        self.assertNotEqual(self.check(), 0)
        plugin.unlink()
        plugin.write_text(source)
        plugin.chmod(0o644)
        self.assertEqual(self.check(), 0)

    def test_every_package_recipe_ships_the_cloud_drive_files_plugin(self):
        source = 'share/nautilus-python/extensions/tuna-clouddrive.py'
        installed = '/nautilus-python/extensions/tuna-clouddrive.py'
        for recipe, lines in (
                ('scripts/tuna-release', (f'install -Dm0644 {source} \\\n    "$STAGE/usr/share{installed}"',)),
                ('packaging/arch/PKGBUILD', (f'install -Dm0644 "$root/{source}" \\\n        "$pkgdir/usr/share{installed}"',)),
                ('packaging/copr/tuna-desktop.spec',
                 (f'install -Dpm0644 {source} %{{buildroot}}%{{_datadir}}{installed}\n',
                  f'\n%{{_datadir}}{installed}\n'))):
            text = (ROOT / recipe).read_text()
            for line in lines:
                with self.subTest(recipe=recipe, line=line):
                    self.assertIn(line, text)

    def test_the_switchblade_manifest_must_be_a_regular_package_file(self):
        # #4137: Switchblade reads the launcher commands from it, so a
        # missing, linked or executable copy leaves them out.
        manifest = self.stage / 'usr/share/switchblade/providers.d/tuna-desktop.toml'
        self.assertEqual(self.check(), 0)
        manifest.unlink()
        self.assertNotEqual(self.check(), 0)
        (manifest.parent / 'other.toml').write_text('x')
        manifest.symlink_to('other.toml')
        self.assertNotEqual(self.check(), 0)
        manifest.unlink()
        manifest.mkdir()
        self.assertNotEqual(self.check(), 0)
        manifest.rmdir()
        (manifest.parent / 'other.toml').unlink()
        shutil.copyfile(ROOT / 'share/switchblade/providers.d/tuna-desktop.toml', manifest)
        manifest.chmod(0o755)
        self.assertNotEqual(self.check(), 0)
        manifest.chmod(0o644)
        self.assertEqual(self.check(), 0)

    def test_every_package_recipe_ships_the_switchblade_manifest(self):
        source = 'share/switchblade/providers.d/tuna-desktop.toml'
        installed = '/switchblade/providers.d/tuna-desktop.toml'
        for recipe, lines in (
                ('scripts/tuna-release', (f'install -Dm0644 {source} \\\n    "$STAGE/usr/share{installed}"',)),
                ('packaging/arch/PKGBUILD', (f'install -Dm0644 "$root/{source}" \\\n        "$pkgdir/usr/share{installed}"',)),
                ('packaging/copr/tuna-desktop.spec',
                 (f'install -Dpm0644 {source} %{{buildroot}}%{{_datadir}}{installed}\n',))):
            text = (ROOT / recipe).read_text()
            for line in lines:
                with self.subTest(recipe=recipe, line=line):
                    self.assertIn(line, text)
        # %install runs as a shell script, so a bare path there is executed;
        # the path belongs in %files, or rpmbuild rejects the unpackaged file.
        spec = (ROOT / 'packaging/copr/tuna-desktop.spec').read_text()
        install, files = spec.split('\n%install\n', 1)[1].split('\n%files', 1)
        self.assertNotIn('\n%{_datadir}' + installed + '\n', install)
        self.assertIn('\n%{_datadir}' + installed + '\n', files)

    def test_every_package_recipe_ships_the_cloud_drive_service(self):
        for recipe, lines in (
                ('packaging/arch/PKGBUILD', ('-p tuna-clouddrive', '"$pkgdir/usr/bin/tuna-clouddrive"',
                                             '"$pkgdir/usr/lib/systemd/user/tuna-clouddrive.service"',
                                             '"$pkgdir/usr/share/applications/org.tuna.CloudDrive.desktop"',
                                             '"$pkgdir/usr/share/applications/org.tuna.CloudDrive.Open.desktop"',
                                             '"$pkgdir/usr/share/mime/packages/org.tuna.CloudDrive.xml"',
                                             '"$pkgdir/usr/share/gnome-shell/search-providers/org.tuna.CloudDrive.search-provider.ini"')),
                ('packaging/copr/tuna-desktop.spec', ('-p tuna-clouddrive',
                                                      '%{buildroot}%{_userunitdir}/tuna-clouddrive.service',
                                                      '\n%{_userunitdir}/tuna-clouddrive.service\n',
                                                      '\n%{_datadir}/applications/org.tuna.CloudDrive.desktop\n',
                                                      '\n%{_datadir}/applications/org.tuna.CloudDrive.Open.desktop\n',
                                                      '\n%{_datadir}/mime/packages/org.tuna.CloudDrive.xml\n',
                                                      '\n%{_datadir}/gnome-shell/search-providers/org.tuna.CloudDrive.search-provider.ini\n')),
                ('flake.nix', ('"-p" "tuna-clouddrive"',))):
            text = (ROOT / recipe).read_text()
            for line in lines:
                with self.subTest(recipe=recipe, line=line):
                    self.assertIn(line, text)
        for recipe in ('packaging/arch/PKGBUILD', 'packaging/copr/tuna-desktop.spec'):
            loops = [line for line in (ROOT / recipe).read_text().splitlines()
                     if line.strip().startswith('for bin in') and 'tuna-identityd' in line]
            self.assertTrue(loops)
            for line in loops:
                self.assertIn(' tuna-clouddrive', line, recipe)

    def test_missing_preferred_gtk(self):
        (self.stage / 'usr/bin/tuna-shell-gtk').unlink()
        self.assertNotEqual(self.check(), 0)

    def test_each_binary_mode_required(self):
        (self.stage / 'usr/bin/tuna-shell-gtk').chmod(0o644)
        self.assertNotEqual(self.check(), 0)

    def test_version_exit_not_hidden_by_pipeline(self):
        (self.stage / 'usr/bin/tuna-shell-gtk').write_text('#!/bin/sh\necho "tuna-shell-gtk 0.1.0"\nexit 9\n')
        self.assertNotEqual(self.check(), 0)

    def test_noisy_or_wrong_whole_line(self):
        for value in ('tuna-shell-gtk 0.1.0 [fixture]', 'wrong-name 0.1.0', 'tuna-shell-gtk 0.1.0\nextra', 'tuna-shell-gtk 0.1.0\n'):
            (self.stage / 'usr/bin/tuna-shell-gtk').write_text('#!/bin/sh\nprintf "%s\\n" "' + value + '"\n')
            self.assertNotEqual(self.check(), 0)

    def test_missing_loaded_elf_dependency(self):
        self.tool('ldd', 'echo "libgtk4-layer-shell.so.0 => not found"')
        self.assertNotEqual(self.check(), 0)

    def test_suffixed_floor_does_not_match(self):
        path = self.tools / 'dpkg-deb'
        path.write_text(path.read_text().replace('libgtk4-layer-shell0 (>= 1.1)', 'not-libgtk4-layer-shell0 (>= 1.1)'))
        self.assertNotEqual(self.check(), 0)

    def test_missing_or_obsolete_pam_runtime_dependency_rejected(self):
        path = self.tools / 'dpkg-deb'
        original = path.read_text()
        for replacement in ('', 'libpam0', 'not-libpam0g'):
            with self.subTest(replacement=replacement):
                path.write_text(original.replace('libpam0g', replacement))
                self.assertNotEqual(self.check(), 0)

    def test_missing_desktop_schemas_runtime_dependency_rejected(self):
        path = self.tools / 'dpkg-deb'
        path.write_text(path.read_text().replace(', gsettings-desktop-schemas', ''))
        self.assertNotEqual(self.check(), 0)

    def test_missing_power_schemas_runtime_dependency_rejected(self):
        path = self.tools / 'dpkg-deb'
        path.write_text(path.read_text().replace(', gnome-settings-daemon-common', ''))
        self.assertNotEqual(self.check(), 0)

    def test_missing_native_colour_runtime_dependency_rejected(self):
        path = self.tools / 'dpkg-deb'
        original = path.read_text()
        for dependency in ('colord', 'gnome-color-manager'):
            with self.subTest(dependency=dependency):
                path.write_text(original.replace(', ' + dependency, ''))
                self.assertNotEqual(self.check(), 0)

    def test_stale_gtk_floor_rejected(self):
        path = self.tools / 'dpkg-deb'
        path.write_text(path.read_text().replace('libgtk-4-1 (>= 4.14)', 'libgtk-4-1 (>= 4.12)'))
        self.assertNotEqual(self.check(), 0)

    def test_missing_helper_interpreter_dependency_rejected(self):
        path = self.tools / 'dpkg-deb'
        path.write_text(path.read_text().replace(', python3', ''))
        self.assertNotEqual(self.check(), 0)

    def test_missing_geoclue_recommendation_rejected(self):
        path = self.tools / 'dpkg-deb'
        path.write_text(path.read_text().replace("'geoclue-2.0, ibus, gstreamer1.0-tools, fuse3'", "'ibus, gstreamer1.0-tools, fuse3'"))
        self.assertNotEqual(self.check(), 0)

    def test_missing_or_non_executable_geoclue_helper_rejected(self):
        helper = self.stage / 'usr/libexec/tuna-geoclue-agent-policy'
        helper.chmod(0o644)
        self.assertNotEqual(self.check(), 0)
        helper.unlink()
        self.assertNotEqual(self.check(), 0)

    def test_launcher_override_denies_before_any_process(self):
        result = subprocess.run(['sh', str(ROOT / 'scripts/lib/tuna-proof-session-launch'), '1', str(ROOT), 'owned'], env=dict(self.env, TUNA_SHELL_BIN='/tmp/wrong'), timeout=5)
        self.assertNotEqual(result.returncode, 0)

    def test_supplied_source_binaries_denied_in_installed_launcher(self):
        result = subprocess.run(['sh', str(ROOT / 'scripts/lib/tuna-proof-session-launch'), '1', str(ROOT), 'owned'], env=dict(self.env, TUNA_PROOF_BIN_DIR='/tmp/source-binaries'), timeout=5)
        self.assertNotEqual(result.returncode, 0)


class ReleaseDelegatePolicy(unittest.TestCase):
    def run_release(self, failure='', version_exit=0, missing_cursor=False, umask=-1):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            tools = root / 'tools'
            tools.mkdir()
            def tool(name, body):
                path = tools / name
                path.write_text('#!/bin/sh\nset -eu\n' + body + '\n')
                path.chmod(0o755)
            tool('git', 'echo v0.1.0')
            tool('cargo', 'test "$*" = "build --locked --release --manifest-path runa/Cargo.toml --target-dir target/runa" || test "$*" = "build --locked --release -p tuna-compositor -p tuna-wallpaper-svg -p tuna-shell-gtk -p tuna-shell-host -p tuna-x11-frames -p tuna-greeter -p tuna-extension-ports -p tuna-extensions-app -p tuna-dictation -p tuna-identityd -p tuna-clouddrive -p tuna-assisted -p tuna-assist-app -p tuna-transfer-app -p tuna-login-passkeys -p tuna-speaker-dsp -p tuna-mic-dsp"')
            tool('dpkg-shlibdeps', 'exit 9' if failure == 'shlibs' else ('echo unknown' if failure == 'malformed' else 'echo "shlibs:Depends=libc6 (>= 2.36)"'))
            # tuna-rename: keep-begin
            tool('dpkg-deb', '''test "$1" = --root-owner-group
test "$2" = --build
assert_mode() {
    actual="$(stat -c %a "$2")"
    [ "$actual" = "$1" ] || {
        echo "staged mode $actual, expected $1: $2" >&2
        exit 1
    }
}
assert_mode 755 "$3"
for path in usr usr/libexec usr/share usr/share/wayland-sessions etc etc/pam.d; do
    assert_mode 755 "$3/$path"
done
assert_mode 755 "$3/usr/libexec/tuna-geoclue-agent-policy"
assert_mode 755 "$3/usr/libexec/tuna-dictation-engine"
assert_mode 755 "$3/usr/libexec/tuna-login-passkeys"
assert_mode 755 "$3/etc/shadow-maint/userdel-post.d/50-tuna-login-passkeys"
assert_mode 755 "$3/usr/libexec/tuna-audio/libtuna_speaker_dsp.so"
assert_mode 755 "$3/usr/libexec/tuna-audio/libtuna_mic_dsp.so"
for path in usr/share/ibus/component/tuna-dictation.xml usr/share/glib-2.0/schemas/org.tuna.dictation.gschema.xml; do
    test -f "$3/$path"; test ! -L "$3/$path"; assert_mode 644 "$3/$path"
done
assert_mode 755 "$3/usr/bin/tuna-identityd"
assert_mode 755 "$3/usr/bin/tuna-clouddrive"
assert_mode 755 "$3/usr/bin/tuna-assisted"
assert_mode 755 "$3/usr/bin/tuna-assist-app"
assert_mode 644 "$3/usr/share/applications/org.tunaos.AssistApp.desktop"
assert_mode 755 "$3/usr/bin/tuna-transfer-app"
assert_mode 644 "$3/usr/share/applications/org.tunaos.TransferApp.desktop"
assert_mode 644 "$3/usr/share/icons/hicolor/scalable/apps/org.tunaos.TransferApp.svg"
assert_mode 644 "$3/usr/share/applications/org.tunaos.Settings.desktop"
assert_mode 644 "$3/usr/share/polkit-1/actions/org.tunaos.settings.disk.policy"
for path in usr/lib/systemd/user/tuna-assisted.service usr/share/dbus-1/services/org.tunaos.Assist1.service; do
    test -f "$3/$path"; test ! -L "$3/$path"; assert_mode 644 "$3/$path"
done
assert_mode 644 "$3/usr/lib/systemd/user/tuna-clouddrive.service"
# The example drop-in is documentation: it is not in a unit directory.
test -f "$3/usr/share/tuna-desktop/examples/tuna-clouddrive/placeholders.conf"
assert_mode 644 "$3/usr/share/tuna-desktop/examples/tuna-clouddrive/placeholders.conf"
test ! -e "$3/usr/lib/systemd/user/tuna-clouddrive.service.d"
assert_mode 644 "$3/usr/share/nautilus-python/extensions/tuna-clouddrive.py"
assert_mode 644 "$3/usr/share/switchblade/providers.d/tuna-desktop.toml"
for path in usr/lib/systemd/user/tuna-identityd.service usr/share/dbus-1/services/org.tunaos.Identity1.service; do
    test -f "$3/$path"; test ! -L "$3/$path"; assert_mode 644 "$3/$path"
done
for path in DEBIAN/control DEBIAN/conffiles; do assert_mode 644 "$3/$path"; done
printf '%s\\n' /etc/pam.d/tuna-lock /etc/pam.d/tuna-lock-fingerprint /etc/pam.d/roost-lock /etc/shadow-maint/userdel-post.d/50-tuna-login-passkeys >"$EXPECTED_CONFFILES"
cmp "$EXPECTED_CONFFILES" "$3/DEBIAN/conffiles"
for path in usr/share/wayland-sessions/roost.desktop etc/pam.d/roost-lock etc/pam.d/tuna-lock etc/pam.d/tuna-lock-fingerprint; do
    test -f "$3/$path"; test ! -L "$3/$path"; test "$(stat -c %a "$3/$path")" = 644
done
for hook in preinst postinst prerm postrm config triggers; do test ! -e "$3/DEBIAN/$hook"; done
cp "$3/DEBIAN/control" "$OUTPUT"''')
            # tuna-rename: keep-end
            # tuna-extensions (the Extensions window) reports no version of
            # its own.
            setup = root / 'runa/setup'
            setup.parent.mkdir()
            setup.write_text('''#!/bin/sh
set -eu
data=runa/.deps/rune-adwaita/apps/tuna-settings/data
mkdir -p "$data"
printf '%s\\n' '[Desktop Entry]' Type=Application Name=Settings Exec=tuna-settings Icon=org.gnome.Settings >"$data/org.tunaos.Settings.desktop"
printf '<policyconfig/>\\n' >"$data/org.tunaos.settings.disk.policy"
''')
            setup.chmod(0o755)
            for name in (*M.BINS, 'tuna-identityd', 'tuna-clouddrive', 'tuna-assisted', 'tuna-assist-app', 'tuna-transfer-app', 'tuna-extensions', 'tuna-dictation-engine', 'tuna-login-passkeys', 'libtuna_speaker_dsp.so', 'libtuna_mic_dsp.so'):
                # Runa is a workspace of its own, built beside the others.
                runa = name in ('runa-tuna', 'tuna-settings')
                path = root / ('target/runa/release' if runa else 'target/release') / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text('#!/bin/sh\necho "' + name + ' 0.1.0"\nexit ' + str(version_exit if name == 'tuna-shell-gtk' else 0) + '\n')
                path.chmod(0o755)
            for name in ('share/wayland-sessions/tuna.desktop', 'share/systemd/user/tuna-session.target', 'share/systemd/user/tuna-greeter.service', 'share/greeter/gnome-login.session.conf', 'share/systemd/user/tuna-initial-setup.service', 'share/initial-setup/gnome-initial-setup.conf', 'share/pam.d/tuna-lock', 'share/pam.d/tuna-lock-fingerprint', 'share/pam.d/gdm-passkey', 'share/polkit-1/actions/org.tuna.LoginPasskeys.policy', 'share/shadow-maint/userdel-post.d/50-tuna-login-passkeys', 'share/xdg-desktop-portal/portals/tuna.portal', 'share/dbus-1/services/org.kde.StatusNotifierWatcher.service', 'packaging/marlin/tuna-portals.conf', 'share/glib-2.0/schemas/org.tuna.shell.gschema.xml', 'packaging/marlin/tuna-geoclue-agent-policy', 'share/compat/wayland-sessions/roost.desktop', 'share/compat/pam.d/roost-lock', 'share/applications/org.tuna.Extensions.desktop', 'share/icons/hicolor/scalable/apps/org.tuna.Extensions.svg', 'share/gnome-shell/search-providers/org.tuna.Extensions.search-provider.ini', 'share/dbus-1/services/org.tuna.Extensions.service', 'share/gnome-control-center/keybindings/50-tuna-shell.xml', 'share/switchblade/providers.d/tuna-desktop.toml', 'share/nautilus-python/extensions/tuna-clouddrive.py', 'share/ibus/component/tuna-dictation.xml', 'share/glib-2.0/schemas/org.tuna.dictation.gschema.xml', 'share/systemd/user/tuna-identityd.service', 'share/dbus-1/services/org.tunaos.Identity1.service', 'share/systemd/user/tuna-assisted.service', 'share/dbus-1/services/org.tunaos.Assist1.service', 'share/applications/org.tunaos.AssistApp.desktop', 'share/applications/org.tunaos.TransferApp.desktop', 'share/icons/hicolor/scalable/apps/org.tunaos.TransferApp.svg', 'share/systemd/user/tuna-clouddrive.service', 'share/applications/org.tuna.CloudDrive.desktop', 'share/applications/org.tuna.CloudDrive.Open.desktop', 'share/mime/packages/org.tuna.CloudDrive.xml', 'share/gnome-shell/search-providers/org.tuna.CloudDrive.search-provider.ini', 'share/systemd/user/tuna-clouddrive.service.d-example/placeholders.conf'):  # tuna-rename: keep
                path = root / name
                path.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(ROOT / name, path)
                path.chmod(0o644)
            copy_shipped_icons(root / 'share/tuna-desktop/icons')
            launcher_check = root / 'scripts/check-launcher-icons'
            launcher_check.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(ROOT / 'scripts/check-launcher-icons', launcher_check)
            # tuna-release stages the Extensions manifests, schemas and
            # icons wholesale (incl. the extensions' own icon theme);
            # the fixture tree needs them too.
            shutil.copytree(ROOT / 'share/tuna/extensions',
                            root / 'share/tuna/extensions', symlinks=True)
            checker = root / 'scripts/tuna-cursor-assets-check'
            checker.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(ROOT / 'scripts/tuna-cursor-assets-check', checker)
            # The model is downloaded by the real script; no network here.
            for name in ('tuna-mic-model',):
                stub = root / 'scripts' / name
                stub.write_text('#!/bin/sh\ninstall -d -m0755 "$(dirname "$1")" "$1"\n')
                stub.chmod(0o755)
            if missing_cursor:
                theme = root / 'share/tuna-desktop/icons/Adwaita'
                manifest = json.loads((theme / 'UPSTREAM.json').read_text())
                entry = next(item for item in manifest['entries'] if item['path'].endswith('.svg'))
                (theme / entry['path']).unlink()
            output = root / 'control'
            result = subprocess.run(['sh', str(ROOT / 'scripts/tuna-release'), '--allow-dirty', '--out', str(root/'out')], cwd=root, env=dict(os.environ, PATH=str(tools)+':'+os.environ['PATH'], OUTPUT=str(output), EXPECTED_CONFFILES=str(root / 'expected-conffiles')), stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=10, umask=umask)
            self.release_diagnostics = (f"release exited {result.returncode}\n"
                                        f"stdout:\n{result.stdout.decode(errors='replace')}\n"
                                        f"stderr:\n{result.stderr.decode(errors='replace')}")
            return result.returncode, output.read_text() if output.exists() else None

    def test_real_release_delegates_locked_build_and_abi_closure(self):
        status, control = self.run_release()
        self.assertEqual(status, 0, self.release_diagnostics)
        self.assertIn('libc6 (>= 2.36)', control)
        self.assertIn('libgtk4-layer-shell0 (>= 1.1)', control)
        for field in ('Replaces', 'Conflicts', 'Provides'):
            self.assertIn(field + ': roost\n', control)  # tuna-rename: keep
        depends = next(line.removeprefix('Depends: ') for line in control.splitlines() if line.startswith('Depends: ')).split(', ')
        self.assertIn('libpam0g', depends)
        # Runa opens it by name, and draws with a driver behind it: Mesa's software
        # one where the graphics card has none.
        self.assertIn('libvulkan1', depends)
        self.assertIn('mesa-vulkan-drivers', depends)
        self.assertIn('gsettings-desktop-schemas', depends)
        self.assertIn('gnome-settings-daemon-common', depends)
        self.assertNotIn('libpam0', depends)
        # tuna-assisted's encoder: videoconvert, vp8enc and vp8dec are required.
        self.assertIn('gstreamer1.0-plugins-base', depends)
        self.assertIn('gstreamer1.0-plugins-good', depends)
        # Its video source, pipewiresrc.
        self.assertIn('gstreamer1.0-pipewire', depends)
        # One versioned floor per GTK-stack library; GTK matches gtk4-sys v4_14,
        # and libadwaita matches libadwaita v1_4.
        for name, floor in [('libgtk-4-1', '(>= 4.14)'), ('libadwaita-1-0', '(>= 1.4)'), ('libgtk4-layer-shell0', '(>= 1.1)')]:
            self.assertEqual([field for field in depends if field.split()[0] == name], [name + ' ' + floor])
        for name in ('gnome-session-canberra', 'libcanberra-gtk3-module', 'libcanberra-pulse', 'sound-theme-freedesktop', 'python3', 'xdg-dbus-proxy'):
            self.assertEqual(depends.count(name), 1, name)
        # GeoClue is recommended, never required: the session runs without it.
        recommends = next(line.removeprefix('Recommends: ') for line in control.splitlines() if line.startswith('Recommends: ')).split(', ')
        self.assertIn('geoclue-2.0', recommends)
        # So is FUSE, which only the cloud drive's opt-in placeholders need.
        self.assertIn('fuse3', recommends)
        self.assertFalse([field for field in depends if field.split()[0] == 'fuse3'])
        self.assertFalse([field for field in depends if field.split()[0].startswith('geoclue')])

    def test_release_stages_protected_ancestors_under_group_writable_umask(self):
        # The actual shell builder runs; its controlled dpkg delegate asserts
        # stage/ancestor modes, both regular bridges, and exact conffiles above.
        status, control = self.run_release(umask=0o002)
        self.assertEqual(status, 0, self.release_diagnostics)
        self.assertIsNotNone(control)

    def test_release_rejects_missing_private_cursor_asset(self):
        status, control = self.run_release(missing_cursor=True)
        self.assertNotEqual(status, 0)
        self.assertIsNone(control)

    def test_shlibs_failure_or_unknown_output_cannot_package(self):
        for failure in ('shlibs', 'malformed'):
            status, control = self.run_release(failure)
            self.assertNotEqual(status, 0)
            self.assertIsNone(control)

    def test_release_version_failure_preserves_fail_closed(self):
        status, control = self.run_release(version_exit=9)
        self.assertNotEqual(status, 0)
        self.assertIsNone(control)


class StartupOverviewPolicy(unittest.TestCase):
    def actual_script(self, mode='1', failure='', after=None, startup=None):
        script = (ROOT / 'scripts/tuna-gtk-shell-proof').read_text()
        start = script.index('if [ "$INSTALLED_PACKAGE" = 1 ]; then', script.index('[ -n "$WID" ] || fail G-PANEL'))
        end = script.index('# The panel is up once', start)
        fragment = script[start:end]
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory)
            original = {'overview_open': True, 'overview_progress': 1, 'locked': False,
                        'pointer_position': [640, 400]}
            (out/'state').write_text(json.dumps(startup or original))
            final = after or dict(original, overview_open=False, overview_progress=0)
            (out/'after').write_text(json.dumps(final))
            prelude = r'''set -eu
. "$ROOT/scripts/lib/tuna-state-snapshot.sh"
fail() { printf 'FAIL:%s\n' "$1" >>"$ARTIFACTS/events"; exit 9; }
pass() { :; }
fixture_a11y() { printf 'a11y\n' >>"$ARTIFACTS/events"; printf '[]' >"$3"; }
python3() {
    printf 'proof:%s\n' "$2" >>"$ARTIFACTS/events"
    case "$FAILURE:$2:$7" in
        start:start:*|before:stable:*/installed-before-escape.json|after:stable:*/installed-after-escape.json) return 9;;
    esac
    printf '{}' >"$7"
}
timeout() { shift; "$@"; }
xdotool() {
    printf 'input:%s\n' "$*" >>"$ARTIFACTS/events"
    case "$1" in
        search) if [ "$FAILURE" = ambiguous ]; then printf '99\n100\n'; else printf '99\n'; fi;;
        getwindowpid) if [ "$FAILURE" = owner ]; then printf '456\n'; else printf '123\n'; fi;;
        getwindowfocus) if [ "$FAILURE" = focus ]; then printf '100\n'; else printf '99\n'; fi;;
        key) cp "$ARTIFACTS/after" "$CSTATE";;
    esac
}
scrot() { printf 'screenshot' >"$1"; }
sleep() { :; }
date() {
    if [ -f "$ARTIFACTS/clock" ]; then clock=$(cat "$ARTIFACTS/clock"); else clock=0; fi
    clock=$((clock + 25)); printf '%s\n' "$clock" >"$ARTIFACTS/clock"; printf '%s\n' "$clock"
}
'''
            env = dict(os.environ, INSTALLED_PACKAGE=mode, FAILURE=failure, PY='fixture_a11y',
                       ROOT=str(ROOT), ARTIFACTS=str(out), CSTATE=str(out/'state'),
                       COMPOSITOR_PID='123', WID='99', WIDTH='1280', HEIGHT='800')
            result = subprocess.run(['bash', '-c', prelude+fragment], env=env,
                                    stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=5)
            return result.returncode, (out/'events').read_text().splitlines(), sorted(p.name for p in out.iterdir())

    def test_actual_installed_admission_precedes_all_input_and_one_escape(self):
        status, events, files = self.actual_script()
        self.assertEqual(status, 0)
        self.assertLess(events.index('proof:start'), next(i for i, x in enumerate(events) if x.startswith('input:')))
        self.assertEqual(events.count('input:key Escape'), 1)
        self.assertEqual(events.count('proof:stable'), 2)
        for path in ('installed-startup-overview.json', 'installed-startup-overview.png',
                     'installed-desktop-before-panel.json', 'a11y-installed-startup.json'):
            self.assertIn(path, files)

    def test_unready_startup_overview_never_sends_escape(self):
        for startup in ({'overview_open': False, 'overview_progress': 0, 'locked': False},
                        {'overview_open': True, 'overview_progress': .5, 'locked': False},
                        {'overview_open': True, 'overview_progress': 1, 'locked': True}):
            with self.subTest(startup=startup):
                status, events, files = self.actual_script(startup=startup)
                self.assertNotEqual(status, 0)
                self.assertNotIn('input:key Escape', events)
                self.assertNotIn('installed-startup-overview.json', files)

    def test_source_mode_never_admits_installed_or_sends_startup_escape(self):
        status, events, files = self.actual_script(mode='0')
        self.assertEqual(status, 0)
        self.assertEqual(events, ['input:windowfocus --sync 99', 'input:mousemove --window 99 640 400'])
        self.assertNotIn('installed-start.json', files)

    def test_failed_original_admission_or_ambiguous_host_prevents_input(self):
        for failure in ('start', 'owner', 'ambiguous'):
            with self.subTest(failure=failure):
                status, events, _ = self.actual_script(failure=failure)
                self.assertNotEqual(status, 0)
                self.assertFalse(any(x.startswith('input:windowfocus') or x.startswith('input:key') for x in events))

    def test_lost_host_focus_or_principal_before_escape_prevents_key(self):
        for failure in ('focus', 'before'):
            with self.subTest(failure=failure):
                status, events, _ = self.actual_script(failure=failure)
                self.assertNotEqual(status, 0)
                self.assertNotIn('input:key Escape', events)

    def test_failed_post_escape_principal_never_accepts_panel_precondition(self):
        status, events, files = self.actual_script(failure='after')
        self.assertNotEqual(status, 0)
        self.assertEqual(events.count('input:key Escape'), 1)
        self.assertNotIn('installed-desktop-before-panel.json', files)

    def test_real_script_restore_predicate_rejects_open_progress_lock_or_wrong_pointer(self):
        valid = {'overview_open': False, 'overview_progress': 0, 'locked': False,
                 'pointer_position': [640, 400]}
        for key, value in [('overview_open', True), ('overview_progress', .5),
                           ('locked', True), ('pointer_position', [1, 1])]:
            with self.subTest(key=key):
                status, events, files = self.actual_script(after=dict(valid, **{key: value}))
                self.assertNotEqual(status, 0)
                self.assertEqual(events.count('input:key Escape'), 1)
                self.assertNotIn('installed-desktop-before-panel.json', files)


if __name__ == '__main__':
    unittest.main()
