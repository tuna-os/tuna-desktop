#!/usr/bin/env python3
"""Unit-only clean-install orchestration; no real container or install proof.

Original archive policy reads real tar streams; container/package CLI remain
controlled fixtures. The container's login-screen checks also run against a
fixture /usr/bin and /etc. Genuine package checks have a separate transition
suite.
"""
import json
import os
import shutil
from pathlib import Path
import subprocess
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / 'check-deb-clean-install'


class CleanInstallTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.package = self.root / 'candidate with spaces.deb'
        self.package.write_text('metadata fixture, not an executable package')
        self.stage = self.root / 'stage'
        # tuna-rename: keep-begin
        for installed, source in (
                ('usr/share/wayland-sessions/tuna.desktop', 'share/wayland-sessions/tuna.desktop'),
                ('usr/share/wayland-sessions/roost.desktop', 'share/compat/wayland-sessions/roost.desktop'),
                ('etc/pam.d/tuna-lock', 'share/pam.d/tuna-lock'),
                ('etc/pam.d/tuna-lock-fingerprint', 'share/pam.d/tuna-lock-fingerprint'),
                ('etc/pam.d/roost-lock', 'share/compat/pam.d/roost-lock'),
                ('etc/shadow-maint/userdel-post.d/50-tuna-login-passkeys',
                 'share/shadow-maint/userdel-post.d/50-tuna-login-passkeys')):
            path = self.stage / installed
            path.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(SCRIPT.parents[1] / source, path)
            path.chmod(0o755 if 'shadow-maint' in installed else 0o644)
        (self.stage / 'conffiles').write_text(
            '/etc/pam.d/tuna-lock\n/etc/pam.d/tuna-lock-fingerprint\n/etc/pam.d/roost-lock\n/etc/shadow-maint/userdel-post.d/50-tuna-login-passkeys\n')
        (self.stage / 'conffiles').chmod(0o644)
        # tuna-rename: keep-end
        for directory in self.stage.rglob('*'):
            if directory.is_dir():
                directory.chmod(0o755)
        self.bin = self.root / 'bin'
        self.bin.mkdir()
        self.log = self.root / 'engine.json'
        self.env = dict(os.environ, PATH=str(self.bin) + os.pathsep + os.environ['PATH'],
                        ENGINE_LOG=str(self.log), BAD_OWNER='0', ENGINE_FAILURE='0',
                        FIXTURE_VERSION='0.1.0-1', FIXTURE=str(self.stage))
        self.tool('dpkg-deb', '''#!/bin/sh
case "$1" in
  -f) printf '%s\\n' "$FIXTURE_VERSION" ;;
  -c) owner=root/root; [ "$BAD_OWNER" = 0 ] || owner=1000/1000
      printf 'drwxr-xr-x %s 0 2026-10-12 20:00 ./\\n' "$owner"
      printf '%s %s 10 2026-10-12 20:00 ./usr/bin/tuna-shell-gtk\\n' '-rwxr-xr-x' "$owner" ;;
  --fsys-tarfile) uid=0; [ "$BAD_OWNER" = 0 ] || uid=1000
      tar --owner="$uid" --group=0 -C "$FIXTURE" -cf - ./usr ./etc ;;
  --ctrl-tarfile) tar --owner=0 --group=0 -C "$FIXTURE" -cf - ./conffiles ;;
  *) exit 99 ;;
esac
''')
        self.tool('docker', '''#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
Path(os.environ['ENGINE_LOG']).write_text(json.dumps(sys.argv[1:]))
sys.exit(int(os.environ['ENGINE_FAILURE']))
''')

    def tool(self, name, body):
        path = self.bin / name
        path.write_text(body)
        path.chmod(0o755)

    def run_check(self):
        return subprocess.run([str(SCRIPT), str(self.package), 'ubuntu:26.04'],
                              env=self.env, text=True, capture_output=True, timeout=60)

    def test_clean_image_and_dependencies_are_explicit(self):
        result = self.run_check()
        self.assertEqual(result.returncode, 0, result.stderr)
        argv = json.loads(self.log.read_text())
        self.assertIn('ubuntu:26.04', argv)
        self.assertIn(f'{self.root}:/pkg:ro', argv)
        self.assertIn('PKG_NAME=candidate with spaces.deb', argv)
        self.assertIn('PKG_VERSION=0.1.0-1', argv)
        body = argv[-1]
        self.assertIn('apt-get install -y --no-install-recommends "/pkg/$PKG_NAME"', body)
        self.assertIn('ldd "$path"', body)
        self.assertIn('"$path" --version', body)
        self.assertNotIn('-dev', body)
        self.assertIn('BIN_VERSION=0.1.0-1', argv)
        self.assertIn('= "$bin $BIN_VERSION"', body)

    def test_prerelease_package_expects_semver_binaries(self):
        # tuna-release maps a SemVer prerelease's hyphen to "~" in the package
        # Version; the binaries keep reporting the SemVer form.
        self.env['FIXTURE_VERSION'] = '0.2.0~beta.1'
        result = self.run_check()
        self.assertEqual(result.returncode, 0, result.stderr)
        argv = json.loads(self.log.read_text())
        self.assertIn('PKG_VERSION=0.2.0~beta.1', argv)
        self.assertIn('BIN_VERSION=0.2.0-beta.1', argv)

    def test_native_audio_runtime_is_checked_without_recommends(self):
        result = self.run_check()
        self.assertEqual(result.returncode, 0, result.stderr)
        body = json.loads(self.log.read_text())[-1]
        self.assertIn('command -v canberra-gtk-play', body)
        self.assertIn('dpkg-query -L libcanberra-pulse', body)
        self.assertIn('dpkg-query -L libcanberra-gtk3-module', body)
        self.assertIn('GTK_MODULES=canberra-gtk-module', body)
        self.assertIn('for event in bell audio-volume-change', body)
        self.assertIn('/usr/share/sounds/freedesktop/stereo/$event.oga', body)

    def test_release_depends_declare_gtk3_canberra_module(self):
        release = (Path(__file__).resolve().parents[1] / 'tuna-release').read_text()
        depends = next(l for l in release.splitlines() if l.startswith('Depends:'))
        self.assertIn('libcanberra-gtk3-module', depends)

    def test_geoclue_helper_interpreter_is_checked_without_recommends(self):
        result = self.run_check()
        self.assertEqual(result.returncode, 0, result.stderr)
        body = json.loads(self.log.read_text())[-1]
        self.assertIn('apt-get install -y --no-install-recommends', body)
        self.assertIn('helper=/usr/libexec/tuna-geoclue-agent-policy', body)
        self.assertIn('"$(head -n 1 "$helper")" = "#!/usr/bin/python3"', body)
        self.assertIn('/usr/bin/python3 -I -c "import ast, sys; ast.parse(open(sys.argv[1]).read())" "$helper"', body)

    def test_non_root_archive_never_reaches_container(self):
        self.env['BAD_OWNER'] = '1'
        result = self.run_check()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('archive ownership rejected', result.stderr)
        self.assertFalse(self.log.exists())

    def test_narrow_bridge_is_checked_and_bad_archive_never_reaches_container(self):
        result = self.run_check()
        self.assertEqual(result.returncode, 0, result.stderr)
        body = json.loads(self.log.read_text())[-1]
        # tuna-rename: keep-begin
        self.assertIn('/usr/share/wayland-sessions/roost.desktop /etc/pam.d/roost-lock /etc/pam.d/tuna-lock '
                      '/etc/pam.d/tuna-lock-fingerprint', body)
        self.assertIn('[ ! -L "$path" ]', body)
        self.assertIn('NoDisplay=true', body)
        self.assertIn('unexpected legacy paths', body)
        self.assertIn('for service in tuna-lock roost-lock', body)
        self.assertIn('auth required pam_fprintd.so\\naccount include login', body)
        for missing in ('etc/pam.d/roost-lock', 'etc/pam.d/tuna-lock-fingerprint'):
            with self.subTest(missing=missing):
                self.log.unlink(missing_ok=True)
                saved = (self.stage / missing).read_bytes()
                (self.stage / missing).unlink()
                result = self.run_check()
                self.assertNotEqual(result.returncode, 0)
                self.assertIn('transition-file-missing', result.stderr)
                self.assertFalse(self.log.exists())
                (self.stage / missing).write_bytes(saved)
                (self.stage / missing).chmod(0o644)
        # tuna-rename: keep-end

    def greeter_checks(self):
        """The container's login-screen checks, as the container runs them."""
        result = self.run_check()
        self.assertEqual(result.returncode, 0, result.stderr)
        body = json.loads(self.log.read_text())[-1]
        start = body.index('# The compositor finds the greeter beside itself')
        end = body.index('\n', body.index('the package enabled the Tuna login screen by itself')) + 1
        return body, body[start:end]

    def run_greeter_checks(self, *, greeter='beside', drop_in=False):
        """Run the container's greeter checks on a fixture /usr/bin and /etc.

        greeter: 'beside' (a file next to tuna-compositor), 'elsewhere' (on
        PATH in another directory), 'symlink' (beside, linking elsewhere) or
        'missing'. drop_in: a gnome-login drop-in at GDM's own path.
        """
        _, checks = self.greeter_checks()
        fixture = Path(tempfile.mkdtemp(dir=self.root))
        usr_bin, other, tools, etc = (fixture / name for name in ('usr-bin', 'other', 'tools', 'etc'))
        for directory in (usr_bin, other, tools):
            directory.mkdir()
        for tool in ('dirname', 'readlink'):
            (tools / tool).symlink_to(shutil.which(tool))
        (usr_bin / 'tuna-compositor').write_text('#!/bin/sh\n')
        (other / 'tuna-greeter').write_text('#!/bin/sh\n')
        if greeter == 'beside':
            (usr_bin / 'tuna-greeter').write_text('#!/bin/sh\n')
        elif greeter == 'symlink':
            (usr_bin / 'tuna-greeter').symlink_to(other / 'tuna-greeter')
        for path in (*usr_bin.iterdir(), other / 'tuna-greeter'):
            path.chmod(0o755)
        gdm_drop_in = etc / 'systemd/user/gnome-session@gnome-login.target.d/gnome-login.session.conf'
        if drop_in:
            gdm_drop_in.parent.mkdir(parents=True)
            gdm_drop_in.write_text('[Unit]\nRequires=tuna-greeter.service\n')
        self.assertIn('/etc/systemd/user/gnome-session@gnome-login.target.d/gnome-login.session.conf', checks)
        checks = checks.replace('/etc/systemd/user/', f'{etc}/systemd/user/')
        path = [usr_bin, tools] if greeter == 'missing' else [usr_bin, other, tools]
        script = 'fail() { echo "check-deb-clean-install (container): $1" >&2; exit 1; }\n' + checks
        return subprocess.run(['/bin/sh', '-euc', script], env={'PATH': os.pathsep.join(map(str, path))},
                              text=True, capture_output=True, timeout=30)

    def test_greeter_ships_beside_the_compositor_and_inactive(self):
        body, _ = self.greeter_checks()
        self.assertIn('tuna-x11-frames tuna-greeter tuna-identityd tuna-clouddrive tuna-assisted tuna-assist-app tuna-transfer-app; do', body)
        self.assertIn('/usr/lib/systemd/user/tuna-greeter.service \\\n'
                      '    /usr/share/tuna-desktop/greeter/gnome-login.session.conf', body)
        result = self.run_greeter_checks()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stderr, '')

    def test_greeter_away_from_the_compositor_fails(self):
        for greeter in ('elsewhere', 'symlink', 'missing'):
            with self.subTest(greeter=greeter):
                result = self.run_greeter_checks(greeter=greeter)
                self.assertEqual(result.returncode, 1)
                self.assertIn('tuna-greeter is not beside tuna-compositor', result.stderr)

    def test_package_enabling_the_login_screen_fails(self):
        result = self.run_greeter_checks(drop_in=True)
        self.assertEqual(result.returncode, 1)
        self.assertIn('the package enabled the Tuna login screen by itself', result.stderr)

    def run_identity_probe(self, *, status, stderr, installed=0):
        """Run the container's identity activation probe against stand-in tools.

        The stand-ins record their arguments; the bus runner answers with
        `status` and `stderr`, as gdbus does for the daemon's reply.
        """
        result = self.run_check()
        self.assertEqual(result.returncode, 0, result.stderr)
        body = json.loads(self.log.read_text())[-1]
        probe = body[body.index('# The identity service starts from its packaged activation file'):
                     body.index('# The attended help service')]
        fixture = Path(tempfile.mkdtemp(dir=self.root))
        log = fixture / 'calls'
        for name, code in (('apt-get', installed), ('dbus-run-session', status)):
            tool = fixture / name
            tool.write_text('#!/bin/sh\necho "' + name + ' $*" >>"$CALLS"\n'
                            + ('printf "%s\\n" "$REPLY_ERROR" >&2\n' if name == 'dbus-run-session' else '')
                            + f'exit {code}\n')
            tool.chmod(0o755)
        script = 'fail() { echo "check-deb-clean-install (container): $1" >&2; exit 1; }\n' + probe
        ran = subprocess.run(['/bin/sh', '-euc', script],
                             env={'PATH': f'{fixture}{os.pathsep}{os.environ["PATH"]}', 'CALLS': str(log),
                                  'REPLY_ERROR': stderr, 'TMPDIR': str(fixture)},
                             text=True, capture_output=True, timeout=30)
        return ran, log.read_text().splitlines()

    IDENTITY_LINE = 'identity service: packaged D-Bus activation OK (WhoAmI answers NoAccount)'

    def test_identity_service_files_are_checked_after_install(self):
        self.assertEqual(self.run_check().returncode, 0)
        body = json.loads(self.log.read_text())[-1]
        self.assertIn('for path in /usr/lib/systemd/user/tuna-identityd.service \\\n'
                      '    /usr/share/dbus-1/services/org.tunaos.Identity1.service; do\n'
                      '    [ -f "$path" ] && [ ! -L "$path" ] || fail "invalid identity service file $path"\n'
                      '    [ "$(stat -c "%u:%g %a" "$path")" = "0:0 644" ]', body)

    def test_identity_probe_accepts_only_the_no_account_error(self):
        no_account = ('Error: GDBus.Error:org.tunaos.Identity1.Error.NoAccount: '
                      'No Matrix account in Online Accounts')
        ran, calls = self.run_identity_probe(status=1, stderr=no_account)
        self.assertEqual(ran.returncode, 0, ran.stderr)
        self.assertEqual(ran.stdout.splitlines(), [self.IDENTITY_LINE])
        # The tools come last, so they cannot hide a missing dependency, and
        # nothing but the bus starts the daemon.
        self.assertEqual(calls, [
            'apt-get install -y --no-install-recommends dbus-daemon libglib2.0-bin',
            'dbus-run-session -- gdbus call --session --timeout 30 --dest org.tunaos.Identity1 '
            '--object-path /org/tunaos/Identity1 --method org.tunaos.Identity1.WhoAmI'])
        for status, stderr in (
                (0, ''), (0, no_account), (124, ''),
                (1, 'Error: GDBus.Error:org.freedesktop.DBus.Error.ServiceUnknown: The name is not activatable'),
                (1, 'Error: GDBus.Error:org.freedesktop.DBus.Error.Spawn.ChildExited: exited with status 127'),
                (1, 'Error: GDBus.Error:org.tunaos.Identity1.Error.Failed: Online Accounts')):
            with self.subTest(status=status, stderr=stderr):
                ran, _ = self.run_identity_probe(status=status, stderr=stderr)
                self.assertEqual(ran.returncode, 1)
                self.assertIn('did not answer WhoAmI with NoAccount', ran.stderr)
                self.assertNotIn(self.IDENTITY_LINE, ran.stdout)

    def test_identity_probe_needs_its_bus_tools(self):
        ran, calls = self.run_identity_probe(status=1, stderr='', installed=100)
        self.assertNotEqual(ran.returncode, 0)
        self.assertEqual(len(calls), 1)
        self.assertNotIn(self.IDENTITY_LINE, ran.stdout)

    CLOUD_DRIVE_LINE = 'cloud drive service: installed, not enabled'

    def run_cloud_drive_checks(self, added=None, *, unit=True, link=None, unit_text='[Service]\n'):
        """Run the container's cloud drive checks on a fixture /etc and /usr."""
        result = self.run_check()
        self.assertEqual(result.returncode, 0, result.stderr)
        body = json.loads(self.log.read_text())[-1]
        start = body.index('# The cloud drive service (#1977')
        end = body.index('\n', body.index(f'echo "{self.CLOUD_DRIVE_LINE}"')) + 1
        fixture = Path(tempfile.mkdtemp(dir=self.root))
        for directory in ('etc', 'usr/lib/systemd/user', 'usr/share/dbus-1/services'):
            (fixture / directory).mkdir(parents=True)
        if unit:
            path = fixture / 'usr/lib/systemd/user/tuna-clouddrive.service'
            path.write_text(unit_text)
            path.chmod(0o644)
        for name, text in (added or {}).items():
            path = fixture / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
        if link:
            path = fixture / link
            path.parent.mkdir(parents=True, exist_ok=True)
            path.symlink_to('/usr/lib/systemd/user/tuna-clouddrive.service')
        checks = body[start:end].replace('/usr/', f'{fixture}/usr/').replace('/etc', f'{fixture}/etc')
        # The fixture is not root-owned.
        checks = checks.replace('"0:0 644"', f'"{os.getuid()}:{os.getgid()} 644"')
        script = 'fail() { echo "check-deb-clean-install (container): $1" >&2; exit 1; }\n' + checks
        return subprocess.run(['/bin/sh', '-euc', script], text=True, capture_output=True, timeout=30)

    def test_cloud_drive_service_is_installed_and_not_enabled(self):
        result = self.run_cloud_drive_checks()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.splitlines(), [self.CLOUD_DRIVE_LINE])
        # Ordering and comments do not start anything.
        result = self.run_cloud_drive_checks({'usr/lib/systemd/user/x.service':
                                              '[Unit]\nAfter=tuna-clouddrive.service\n'
                                              '# Wants=tuna-clouddrive.service\n'})
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_cloud_drive_opener_files_are_checked(self):
        result = self.run_check()
        self.assertEqual(result.returncode, 0, result.stderr)
        body = json.loads(self.log.read_text())[-1]
        start = body.index('# The opener of web-only items')
        end = body.index('\n', body.index('echo "cloud drive opener: installed"')) + 1
        sources = ('share/mime/packages/org.tuna.CloudDrive.xml',
                   'share/applications/org.tuna.CloudDrive.Open.desktop')
        repository = Path(__file__).resolve().parents[2]
        for broken in (None, *sources):
            with self.subTest(broken=broken):
                fixture = Path(tempfile.mkdtemp(dir=self.root))
                for source in sources:
                    path = fixture / 'usr' / source
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_text('' if source == broken else (repository / source).read_text())
                    path.chmod(0o644)
                checks = body[start:end].replace('/usr/share', f'{fixture}/usr/share')
                checks = checks.replace('"0:0 644"', f'"{os.getuid()}:{os.getgid()} 644"')
                script = 'fail() { echo "$1" >&2; exit 1; }\n' + checks
                ran = subprocess.run(['/bin/sh', '-euc', script], text=True,
                                     capture_output=True, timeout=30)
                self.assertEqual(ran.returncode == 0, broken is None, ran.stderr)

    def test_missing_enabled_or_activatable_cloud_drive_service_fails(self):
        for case in (
                {'unit': False},
                {'link': 'etc/systemd/user/graphical-session.target.wants/tuna-clouddrive.service'},
                {'link': 'etc/systemd/user/alias.service'},
                {'added': {'usr/lib/systemd/user/tuna-session.target.wants/tuna-clouddrive.service': ''}},
                {'added': {'usr/share/dbus-1/services/x.service': '[D-BUS Service]\nName=org.tuna.CloudDrive\n'}},
                *({'added': {'usr/lib/systemd/user/tuna-session.target': f'[Unit]\n{key}=tuna-clouddrive.service\n'}}
                  for key in ('Wants', 'Requires', 'BindsTo', 'Upholds', 'OnFailure', 'OnSuccess')),
                {'added': {'etc/systemd/user/x.service.d/drive.conf':
                           '[Unit]\nWants=a.service tuna-clouddrive.service\n'}},
                {'added': {'usr/share/tuna-desktop/greeter/gnome-login.session.conf':
                           '[Unit]\nRequires=tuna-clouddrive.service\n'}},
                {'added': {'usr/lib/systemd/user/x.timer': '[Timer]\nUnit=tuna-clouddrive.service\n'}},
                {'added': {'usr/lib/systemd/user/tuna-clouddrive.timer': '[Timer]\nOnStartupSec=1\n'}},
                {'added': {'usr/lib/systemd/user/tuna-clouddrive.socket': '[Socket]\n'}},
                {'added': {'usr/lib/systemd/user/tuna-clouddrive.path': '[Path]\n'}},
                {'unit_text': '[Service]\n[Install]\nWantedBy=default.target\n'}):
            with self.subTest(case=case):
                result = self.run_cloud_drive_checks(**case)
                self.assertEqual(result.returncode, 1, result.stderr)
                self.assertNotIn(self.CLOUD_DRIVE_LINE, result.stdout)

    def test_container_failure_is_not_a_pass(self):
        self.env['ENGINE_FAILURE'] = '8'
        result = self.run_check()
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('clean install on ubuntu:26.04 failed', result.stderr)

    def test_missing_package_is_rejected(self):
        self.package.unlink()
        self.assertNotEqual(self.run_check().returncode, 0)
        self.assertFalse(self.log.exists())


if __name__ == '__main__':
    unittest.main()
