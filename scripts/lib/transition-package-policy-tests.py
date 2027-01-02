#!/usr/bin/env python3
# tuna-rename: keep-file
"""Real .deb archive/checker regressions for the exact two-file transition.

Uses native cc, dpkg-deb, ldd and desktop-file-validate. Only the release-builder
staging regression controls cargo, git and dpkg-shlibdeps, with native ELF
fixture binaries; the production builder and archive/checker tools stay real.
These are package-content, release-staging and staged-Arch tests, not full
release, installed upgrade, native PAM, GDM, old-compositor unlock, pacman
replacement or Marlin qualification.
All writes and executions use disposable roots; no host PAM or accounts change.
"""
import copy
import importlib.util
import io
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / 'scripts/check-release-package'
RELEASE_SCRIPT = ROOT / 'scripts/tuna-release'
_spec = importlib.util.spec_from_file_location('transition_policy', ROOT / 'scripts/lib/transition-package-policy.py')
M = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(M)
# Expectations are maintained here, never imported from the policy under test.
BINS = ('tuna-compositor', 'tuna-session', 'runa-tuna', 'tuna-settings', 'tuna-shell-gtk',
        'tuna-ibus-bridge', 'tuna-wallpaper-svg', 'tuna-x11-frames', 'tuna-greeter',
        'tuna-identityd', 'tuna-clouddrive', 'tuna-assisted', 'tuna-assist-app', 'tuna-transfer-app')
GREETER_UNIT = 'usr/lib/systemd/user/tuna-greeter.service'
GREETER_DROP_IN = 'usr/share/tuna-desktop/greeter/gnome-login.session.conf'
INITIAL_SETUP_UNIT = 'usr/lib/systemd/user/tuna-initial-setup.service'
INITIAL_SETUP_DROP_IN = 'usr/share/tuna-desktop/initial-setup/gnome-initial-setup.conf'
IDENTITY_UNIT = 'usr/lib/systemd/user/tuna-identityd.service'
IDENTITY_ACTIVATION = 'usr/share/dbus-1/services/org.tunaos.Identity1.service'
ASSIST_UNIT = 'usr/lib/systemd/user/tuna-assisted.service'
ASSIST_ACTIVATION = 'usr/share/dbus-1/services/org.tunaos.Assist1.service'
ASSIST_ENTRY = 'usr/share/applications/org.tunaos.AssistApp.desktop'
TRANSFER_ENTRY = 'usr/share/applications/org.tunaos.TransferApp.desktop'
TRANSFER_ICON = 'usr/share/icons/hicolor/scalable/apps/org.tunaos.TransferApp.svg'
SETTINGS_ENTRY = 'usr/share/applications/org.tunaos.Settings.desktop'
SETTINGS_POLICY = 'usr/share/polkit-1/actions/org.tunaos.settings.disk.policy'
SETTINGS_TEXT = '[Desktop Entry]\nType=Application\nName=Settings\nExec=tuna-settings\nIcon=org.gnome.Settings\nCategories=Settings;\n'
# runa/setup, which fetches that entry, without the network.
RUNA_SETUP_STUB = f'''#!/bin/sh
set -eu
data=runa/.deps/rune-adwaita/apps/tuna-settings/data
mkdir -p "$data"
cat >"$data/org.tunaos.Settings.desktop" <<'EOF'
{SETTINGS_TEXT}EOF
echo '<policyconfig/>' >"$data/org.tunaos.settings.disk.policy"
printf '%s\\n' '[Desktop Entry]' Type=Application 'Exec=tuna-settings camera-watch' >"$data/org.tunaos.Settings.Camera.desktop"
'''
EXTENSIONS_ICON = 'usr/share/icons/hicolor/scalable/apps/org.tuna.Extensions.svg'
CLOUDDRIVE_UNIT = 'usr/lib/systemd/user/tuna-clouddrive.service'
CLOUDDRIVE_ENTRY = 'usr/share/applications/org.tuna.CloudDrive.desktop'
CLOUDDRIVE_OPENER = 'usr/share/applications/org.tuna.CloudDrive.Open.desktop'
CLOUDDRIVE_MIME = 'usr/share/mime/packages/org.tuna.CloudDrive.xml'
CLOUDDRIVE_PROVIDER = 'usr/share/gnome-shell/search-providers/org.tuna.CloudDrive.search-provider.ini'
CLOUDDRIVE_PLACEHOLDERS = 'usr/share/tuna-desktop/examples/tuna-clouddrive/placeholders.conf'
SHELL_SCHEMA = 'usr/share/glib-2.0/schemas/org.tuna.shell.gschema.xml'
SHELL_KEYS = 'usr/share/gnome-control-center/keybindings/50-tuna-shell.xml'
SWITCHBLADE_MANIFEST = 'usr/share/switchblade/providers.d/tuna-desktop.toml'
DICTATION_SCHEMA = 'usr/share/glib-2.0/schemas/org.tuna.dictation.gschema.xml'
DICTATION_COMPONENT = 'usr/share/ibus/component/tuna-dictation.xml'
DICTATION_ENGINE = 'usr/libexec/tuna-dictation-engine'
SPEAKER_PLUGIN = 'usr/libexec/tuna-audio/libtuna_speaker_dsp.so'
MIC_PLUGIN = 'usr/libexec/tuna-audio/libtuna_mic_dsp.so'
MIC_MODEL_FILES = ('dpdfnet2_48khz_hr.f32', 'dpdfnet2_48khz_hr.f32.LICENSE')
# The script that downloads the model, without the download.
MODEL_STUBS = {script: f'''#!/bin/sh
set -eu
install -d -m0755 "$(dirname "$1")" "$1"
for name in {' '.join(files)}; do
    printf '%s\\n' "$name" >"$1/$name"
    chmod 0644 "$1/$name"
done
''' for script, files in (('tuna-mic-model', MIC_MODEL_FILES),)}
NAUTILUS_CLOUDDRIVE = 'usr/share/nautilus-python/extensions/tuna-clouddrive.py'
SESSION = 'usr/share/wayland-sessions/tuna.desktop'
OLD_SESSION = 'usr/share/wayland-sessions/roost.desktop'
PAM = 'etc/pam.d/tuna-lock'
FP_PAM = 'etc/pam.d/tuna-lock-fingerprint'
OLD_PAM = 'etc/pam.d/roost-lock'
PASSKEY_HOOK = 'etc/shadow-maint/userdel-post.d/50-tuna-login-passkeys'
DESKTOP = '''[Desktop Entry]
Name=Tuna Desktop
Comment=Tuna Desktop (GNOME-style shell with optional scrollable tiling)
Exec=tuna-session
TryExec=tuna-session
Type=Application
DesktopNames=Tuna;GNOME;
X-GDM-SessionRegisters=true
'''
PAM_TEXT = 'auth include login\naccount include login\n'
FP_PAM_TEXT = 'auth required pam_fprintd.so\naccount include login\n'
CONFFILES = '/etc/pam.d/tuna-lock\n/etc/pam.d/tuna-lock-fingerprint\n/etc/pam.d/roost-lock\n/etc/shadow-maint/userdel-post.d/50-tuna-login-passkeys\n'


def member(name, body=b'', kind=tarfile.REGTYPE, mode=0o644, target=''):
    item = tarfile.TarInfo(name)
    item.type, item.mode, item.linkname = kind, mode, target
    item.uid = item.gid = 0
    item.uname = item.gname = 'root'
    if isinstance(body, str):
        body = body.encode()
    item.size = len(body) if kind == tarfile.REGTYPE else 0
    return item, body


def tar_bytes(entries):
    out = io.BytesIO()
    with tarfile.open(fileobj=out, mode='w', format=tarfile.USTAR_FORMAT) as archive:
        for item, body in entries:
            archive.addfile(item, io.BytesIO(body) if item.isfile() else None)
    return out.getvalue()


def read_tar(raw):
    with tarfile.open(fileobj=io.BytesIO(raw), mode='r:') as archive:
        return [(copy.copy(item), archive.extractfile(item).read() if item.isfile() else b'')
                for item in archive]


def deb_bytes(data, control):
    # A plain ar container preserves deliberately malformed/duplicate tar names.
    # Real dpkg-deb must read it; no extraction or installer is used to make it.
    result = bytearray(b'!<arch>\n')
    for name, raw in (('debian-binary', b'2.0\n'), ('control.tar', control), ('data.tar', data)):
        result.extend(f'{name + "/":<16}{0:<12}{0:<6}{0:<6}{0o100644:<8o}{len(raw):<10}`\n'.encode())
        result.extend(raw)
        if len(raw) % 2:
            result.extend(b'\n')
    return bytes(result)


def replace(entries, name, replacement=None):
    result = [(item, body) for item, body in entries if item.name.removeprefix('./') != name]
    if replacement is not None:
        result.append(replacement)
    return result


def stub_scripts(tree):
    """tree/scripts: the checkout's, but for the model downloader (no network here)."""
    (tree / 'scripts').mkdir()
    for script in (ROOT / 'scripts').iterdir():
        if script.name not in MODEL_STUBS:
            (tree / 'scripts' / script.name).symlink_to(script)
    for name, text in MODEL_STUBS.items():
        stub = tree / 'scripts' / name
        stub.write_text(text)
        stub.chmod(0o755)


class GenuineTransitionPackages(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        # Missing native dependencies must fail this suite, rather than silently
        # converting its required genuine-package coverage into skipped tests.
        for tool in ('cc', 'dpkg-deb', 'ldd', 'desktop-file-validate', 'bash'):
            if shutil.which(tool) is None:
                raise RuntimeError(f'required package-test dependency missing: {tool}')
        cls.temp = tempfile.TemporaryDirectory(prefix='tuna-transition-')
        cls.addClassCleanup(cls.temp.cleanup)
        cls.root = Path(cls.temp.name)
        cls.stage = cls.root / 'stage'
        cls.stage.mkdir(mode=0o755)
        source = cls.root / 'version.c'
        source.write_text('''#include <stdio.h>
#include <string.h>
int main(int argc, char **argv) {
    const char *name = strrchr(argv[0], '/');
    if (argc != 2 || strcmp(argv[1], "--version")) return 2;
    printf("%s 0.1.0-beta.1\\n", name ? name + 1 : argv[0]);
    return 0;
}
''')
        cls.elf = cls.root / 'native-version'
        subprocess.run(['cc', '-Wall', '-Wextra', '-Werror', str(source), '-o', str(cls.elf)], check=True, timeout=120)
        for name in BINS:
            path = cls.stage / 'usr/bin' / name
            path.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(cls.elf, path)
            path.chmod(0o755)
        for name, body in ((SESSION, DESKTOP), (OLD_SESSION, DESKTOP + 'NoDisplay=true\n'),
                           (PAM, PAM_TEXT), (FP_PAM, FP_PAM_TEXT), (OLD_PAM, PAM_TEXT),
                           (PASSKEY_HOOK, (ROOT / 'share/shadow-maint/userdel-post.d/50-tuna-login-passkeys').read_text()),
                           ('usr/lib/pam.d/gdm-passkey', (ROOT / 'share/pam.d/gdm-passkey').read_text()),
                           ('usr/share/polkit-1/actions/org.tuna.LoginPasskeys.policy',
                            (ROOT / 'share/polkit-1/actions/org.tuna.LoginPasskeys.policy').read_text()),
                           ('usr/lib/systemd/user/tuna-session.target', '[Unit]\nDescription=Fixture session\n'),
                           (GREETER_UNIT, (ROOT / 'share/systemd/user/tuna-greeter.service').read_text()),
                           (GREETER_DROP_IN, (ROOT / 'share/greeter/gnome-login.session.conf').read_text()),
                           (INITIAL_SETUP_UNIT, (ROOT / 'share/systemd/user/tuna-initial-setup.service').read_text()),
                           (INITIAL_SETUP_DROP_IN, (ROOT / 'share/initial-setup/gnome-initial-setup.conf').read_text()),
                           (IDENTITY_UNIT, (ROOT / 'share/systemd/user/tuna-identityd.service').read_text()),
                           (IDENTITY_ACTIVATION, (ROOT / 'share/dbus-1/services/org.tunaos.Identity1.service').read_text()),
                           (ASSIST_UNIT, (ROOT / 'share/systemd/user/tuna-assisted.service').read_text()),
                           (ASSIST_ACTIVATION, (ROOT / 'share/dbus-1/services/org.tunaos.Assist1.service').read_text()),
                           (ASSIST_ENTRY, (ROOT / 'share/applications/org.tunaos.AssistApp.desktop').read_text()),
                           (TRANSFER_ENTRY, (ROOT / 'share/applications/org.tunaos.TransferApp.desktop').read_text()),
                           (TRANSFER_ICON, (ROOT / 'share/icons/hicolor/scalable/apps/org.tunaos.TransferApp.svg').read_text()),
                           (SETTINGS_ENTRY, SETTINGS_TEXT),
                           (SETTINGS_POLICY, '<policyconfig/>\n'),
                           (EXTENSIONS_ICON, (ROOT / 'share/icons/hicolor/scalable/apps/org.tuna.Extensions.svg').read_text()),
                           (CLOUDDRIVE_UNIT, (ROOT / 'share/systemd/user/tuna-clouddrive.service').read_text()),
                           (CLOUDDRIVE_ENTRY, (ROOT / 'share/applications/org.tuna.CloudDrive.desktop').read_text()),
                           (CLOUDDRIVE_OPENER, (ROOT / 'share/applications/org.tuna.CloudDrive.Open.desktop').read_text()),
                           (CLOUDDRIVE_MIME, (ROOT / 'share/mime/packages/org.tuna.CloudDrive.xml').read_text()),
                           (CLOUDDRIVE_PROVIDER, (ROOT / 'share/gnome-shell/search-providers/org.tuna.CloudDrive.search-provider.ini').read_text()),
                           # 3f: the placeholders example ships as documentation, and
                           # scripts/tuna-release installs it at this path.
                           (CLOUDDRIVE_PLACEHOLDERS, (ROOT / 'share/systemd/user/tuna-clouddrive.service.d-example/placeholders.conf').read_text()),
                           (SHELL_SCHEMA, (ROOT / 'share/glib-2.0/schemas/org.tuna.shell.gschema.xml').read_text()),
                           (SHELL_KEYS, (ROOT / 'share/gnome-control-center/keybindings/50-tuna-shell.xml').read_text()),
                           (SWITCHBLADE_MANIFEST, (ROOT / 'share/switchblade/providers.d/tuna-desktop.toml').read_text()),
                           (DICTATION_SCHEMA, (ROOT / 'share/glib-2.0/schemas/org.tuna.dictation.gschema.xml').read_text()),
                           (DICTATION_COMPONENT, (ROOT / 'share/ibus/component/tuna-dictation.xml').read_text()),
                           (NAUTILUS_CLOUDDRIVE, (ROOT / 'share/nautilus-python/extensions/tuna-clouddrive.py').read_text()),
                           ('DEBIAN/conffiles', CONFFILES), ('DEBIAN/control', '''Package: tuna-desktop
Version: 0.1.0~beta.1
Architecture: amd64
Maintainer: Tuna fixture <fixture@example.invalid>
Description: disposable archive policy fixture
Depends: libgtk4-layer-shell0 (>= 1.1), libgtk-4-1 (>= 4.14), libadwaita-1-0 (>= 1.4), libgweather-4-0t64 (>= 4.4) | libgweather-4-0 (>= 4.4), libpam0g, libvulkan1, mesa-vulkan-drivers, gsettings-desktop-schemas, gnome-settings-daemon-common, python3, colord, gnome-color-manager
Recommends: geoclue-2.0, fuse3
Replaces: roost
Conflicts: roost
Provides: roost
''')):
            path = cls.stage / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(body)
            path.chmod(0o644)
        shutil.copytree(ROOT / 'share/tuna-desktop/icons', cls.stage / 'usr/share/tuna-desktop/icons', symlinks=True)
        (cls.stage / 'usr/libexec').mkdir()
        shutil.copyfile(ROOT / 'packaging/marlin/tuna-geoclue-agent-policy', cls.stage / 'usr/libexec/tuna-geoclue-agent-policy')
        shutil.copyfile(cls.elf, cls.stage / DICTATION_ENGINE)
        shutil.copyfile(cls.elf, cls.stage / 'usr/libexec/tuna-login-passkeys')
        (cls.stage / SPEAKER_PLUGIN).parent.mkdir()
        shutil.copyfile(cls.elf, cls.stage / SPEAKER_PLUGIN)
        shutil.copyfile(cls.elf, cls.stage / MIC_PLUGIN)
        for name in MIC_MODEL_FILES:
            (cls.stage / MIC_PLUGIN).with_name(name).write_text(name + '\n')
        for path in cls.stage.rglob('*'):
            if not path.is_symlink():
                executable = path.parent in (cls.stage / 'usr/bin', cls.stage / 'usr/libexec', (cls.stage / PASSKEY_HOOK).parent)
                path.chmod(0o755 if path.is_dir() or executable else 0o644)
        cls.baseline = cls.root / 'genuine.deb'
        subprocess.run(['dpkg-deb', '--root-owner-group', '-Znone', '--build', str(cls.stage), str(cls.baseline)],
                       check=True, capture_output=True, timeout=120)
        cls.data = read_tar(subprocess.check_output(['dpkg-deb', '--fsys-tarfile', str(cls.baseline)], timeout=120))
        cls.control = read_tar(subprocess.check_output(['dpkg-deb', '--ctrl-tarfile', str(cls.baseline)], timeout=120))

    def check(self, data=None, control=None):
        path = self.root / 'candidate.deb'
        path.write_bytes(deb_bytes(tar_bytes(self.data if data is None else data),
                                   tar_bytes(self.control if control is None else control)))
        return subprocess.run([str(SCRIPT), str(path)], text=True, capture_output=True, timeout=30)

    def reject(self, *, data=None, control=None, reason):
        result = self.check(data, control)
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn(reason, result.stderr, result.stderr)
        self.assertNotIn(' OK (version ', result.stdout)

    def test_genuine_package_has_exact_regular_bridge_and_native_binaries(self):
        result = subprocess.run([str(SCRIPT), str(self.baseline)], text=True, capture_output=True, timeout=30)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('OK (version 0.1.0~beta.1)', result.stdout)
        entries = {item.name.removeprefix('./'): (item, body) for item, body in self.data}
        self.assertEqual({name for name in entries if 'roost' in name.lower()}, {OLD_SESSION, OLD_PAM})
        for path, body in ((OLD_SESSION, (DESKTOP + 'NoDisplay=true\n').encode()), (OLD_PAM, PAM_TEXT.encode())):
            item, content = entries[path]
            self.assertTrue(item.isfile())
            self.assertEqual((item.mode, item.uid, item.gid), (0o644, 0, 0))
            self.assertEqual(content, body)
        for name in BINS:
            self.assertEqual(entries['usr/bin/' + name][1][:4], b'\x7fELF')
        self.assertEqual(next(body.decode() for item, body in self.control if item.name == './conffiles'), CONFFILES)

    def test_native_colour_consumers_are_required_in_real_package_metadata(self):
        control = next(body for item, body in self.control
                       if item.name.removeprefix('./') == 'control')
        for dependency in ('colord', 'gnome-color-manager'):
            with self.subTest(dependency=dependency):
                without_dependency = control.replace((', ' + dependency).encode(), b'')
                changed = replace(self.control, 'control', member('control', without_dependency))
                self.reject(control=changed, reason='missing runtime floor ' + dependency)

    def test_actual_release_builder_preserves_safe_archive_modes_under_umask_002(self):
        """Exercise production staging, with controlled build/tag/ABI delegates.

        Native cc-built ELF fixtures replace Cargo output; git supplies the
        fixture tag and dpkg-shlibdeps supplies a bounded dependency string.
        Neither dpkg-deb nor the archive, desktop or ELF validators is mocked.
        This proves staging metadata, not a real release build/ABI closure.
        """
        work = self.root / 'release-builder'
        target = work / 'target/release'
        target.mkdir(parents=True)
        runa = work / 'target/runa/release'
        runa.mkdir(parents=True)
        for name in (*BINS, 'tuna-extensions', 'tuna-dictation-engine', 'tuna-login-passkeys', 'libtuna_speaker_dsp.so', 'libtuna_mic_dsp.so'):
            shutil.copyfile(self.elf, (runa if name in ('runa-tuna', 'tuna-settings') else target) / name)
        (work / 'runa').mkdir()
        (work / 'runa/setup').write_text(RUNA_SETUP_STUB)
        (work / 'runa/setup').chmod(0o755)
        # The actual builder reads checked-in assets and cursor validation;
        # only its output, build fixtures and staging roots are disposable.
        for name in ('share', 'packaging'):
            (work / name).symlink_to(ROOT / name, target_is_directory=True)
        stub_scripts(work)
        delegates = work / 'controlled-delegates'
        delegates.mkdir()
        commands = {
            'cargo': '''test "$*" = 'build --locked --release --manifest-path runa/Cargo.toml --target-dir target/runa' || test "$*" = 'build --locked --release -p tuna-compositor -p tuna-wallpaper-svg -p tuna-shell-gtk -p tuna-shell-host -p tuna-x11-frames -p tuna-greeter -p tuna-extension-ports -p tuna-extensions-app -p tuna-dictation -p tuna-identityd -p tuna-clouddrive -p tuna-assisted -p tuna-assist-app -p tuna-transfer-app -p tuna-login-passkeys -p tuna-speaker-dsp -p tuna-mic-dsp'
test "$TUNA_VERSION" = '0.1.0-beta.1'
''',
            'git': '''test "$*" = 'describe --tags --exact-match --match v[0-9]* HEAD'
printf '%s\\n' v0.1.0-beta.1
''',
            'dpkg-shlibdeps': '''test "$*" = '-O -eusr/bin/tuna-compositor -eusr/bin/tuna-session -eusr/bin/runa-tuna -eusr/bin/tuna-settings -eusr/bin/tuna-shell-gtk -eusr/bin/tuna-ibus-bridge -eusr/bin/tuna-wallpaper-svg -eusr/bin/tuna-x11-frames -eusr/bin/tuna-greeter -eusr/bin/tuna-identityd -eusr/bin/tuna-clouddrive -eusr/bin/tuna-assisted -eusr/bin/tuna-assist-app -eusr/bin/tuna-transfer-app -eusr/bin/tuna-extensions -eusr/libexec/tuna-dictation-engine -eusr/libexec/tuna-login-passkeys'
printf '%s\\n' 'shlibs:Depends=libc6 (>= 2.34)'
''',
        }
        for name, body in commands.items():
            path = delegates / name
            path.write_text('#!/bin/sh\nset -eu\n' + body)
            path.chmod(0o755)
        staging_tmp = work / 'tmp'
        staging_tmp.mkdir()
        result = subprocess.run([str(RELEASE_SCRIPT), '--allow-dirty', '--out', str(work / 'dist')],
            cwd=work, env=dict(os.environ, PATH=str(delegates) + os.pathsep + os.environ['PATH'],
                               TMPDIR=str(staging_tmp)),
            text=True, capture_output=True, timeout=60, umask=0o002)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        package = work / 'dist/tuna-desktop_0.1.0~beta.1_amd64.deb'
        self.assertTrue(package.is_file(), result.stdout)
        # Inspect original archives, so extraction cannot conceal unsafe modes.
        data = {item.name.removeprefix('./'): (item, body) for item, body in
                read_tar(subprocess.check_output(['dpkg-deb', '--fsys-tarfile', str(package)], timeout=120))}
        control = {item.name.removeprefix('./'): (item, body) for item, body in
                   read_tar(subprocess.check_output(['dpkg-deb', '--ctrl-tarfile', str(package)], timeout=120))}
        for name in ('etc', 'etc/pam.d', 'usr', 'usr/bin', 'usr/share', 'usr/share/wayland-sessions'):
            with self.subTest(ancestor=name):
                item, _ = data[name]
                self.assertTrue(item.isdir())
                self.assertEqual((item.mode, item.uid, item.gid), (0o755, 0, 0))
        for name in ('control', 'conffiles'):
            with self.subTest(control_member=name):
                item, _ = control[name]
                self.assertTrue(item.isfile())
                self.assertEqual((item.mode, item.uid, item.gid), (0o644, 0, 0))
        self.assertEqual(control['conffiles'][1].decode(), CONFFILES)
        self.assertEqual({name for name in data if 'roost' in name.lower()}, {OLD_SESSION, OLD_PAM})
        for name in BINS:
            self.assertEqual(data['usr/bin/' + name][1][:4], b'\x7fELF')
            # The fixture has a symbol table, and the package must not.
            self.assertNotIn(b'.symtab\0', data['usr/bin/' + name][1])
        self.assertIn(b'.symtab\0', self.elf.read_bytes())
        # The login screen ships inactive (#1164): the unit and the drop-in
        # as checked in, nothing under GDM's gnome-login drop-in directory.
        for name, source in ((GREETER_UNIT, 'share/systemd/user/tuna-greeter.service'),
                             (GREETER_DROP_IN, 'share/greeter/gnome-login.session.conf'),
                             (INITIAL_SETUP_UNIT, 'share/systemd/user/tuna-initial-setup.service'),
                             (INITIAL_SETUP_DROP_IN, 'share/initial-setup/gnome-initial-setup.conf'),
                             (IDENTITY_UNIT, 'share/systemd/user/tuna-identityd.service'),
                             (IDENTITY_ACTIVATION, 'share/dbus-1/services/org.tunaos.Identity1.service'),
                             (ASSIST_UNIT, 'share/systemd/user/tuna-assisted.service'),
                             (ASSIST_ACTIVATION, 'share/dbus-1/services/org.tunaos.Assist1.service'),
                             (ASSIST_ENTRY, 'share/applications/org.tunaos.AssistApp.desktop'),
                             (TRANSFER_ENTRY, 'share/applications/org.tunaos.TransferApp.desktop'),
                             (TRANSFER_ICON, 'share/icons/hicolor/scalable/apps/org.tunaos.TransferApp.svg'),
                             (EXTENSIONS_ICON, 'share/icons/hicolor/scalable/apps/org.tuna.Extensions.svg'),
                             (CLOUDDRIVE_UNIT, 'share/systemd/user/tuna-clouddrive.service'),
                             (CLOUDDRIVE_ENTRY, 'share/applications/org.tuna.CloudDrive.desktop'),
                             (CLOUDDRIVE_OPENER, 'share/applications/org.tuna.CloudDrive.Open.desktop'),
                             (CLOUDDRIVE_MIME, 'share/mime/packages/org.tuna.CloudDrive.xml'),
                             (CLOUDDRIVE_PROVIDER, 'share/gnome-shell/search-providers/org.tuna.CloudDrive.search-provider.ini'),
                             (SHELL_SCHEMA, 'share/glib-2.0/schemas/org.tuna.shell.gschema.xml'),
                             (SHELL_KEYS, 'share/gnome-control-center/keybindings/50-tuna-shell.xml'),
                             (SWITCHBLADE_MANIFEST, 'share/switchblade/providers.d/tuna-desktop.toml'),
                             (DICTATION_SCHEMA, 'share/glib-2.0/schemas/org.tuna.dictation.gschema.xml'),
                             (DICTATION_COMPONENT, 'share/ibus/component/tuna-dictation.xml')):
            item, body = data[name]
            self.assertEqual((item.mode, item.uid, item.gid), (0o644, 0, 0))
            self.assertEqual(body, (ROOT / source).read_bytes())
        item, body = data[SETTINGS_ENTRY]
        self.assertEqual((item.mode, item.uid, item.gid), (0o644, 0, 0))
        self.assertEqual(body, SETTINGS_TEXT.encode())
        self.assertFalse([name for name in data if 'gnome-session@' in name])
        # The identity service (#1547) is D-Bus activated, never enabled.
        item, _ = data['usr/bin/tuna-identityd']
        self.assertEqual((item.mode, item.uid, item.gid), (0o755, 0, 0))
        self.assertEqual({name for name in data if 'identityd' in name.lower()},
                         {'usr/bin/tuna-identityd', IDENTITY_UNIT})
        checked = subprocess.run([str(SCRIPT), str(package)],
            text=True, capture_output=True, timeout=30, umask=0o002)
        self.assertEqual(checked.returncode, 0, checked.stdout + checked.stderr)
        self.assertIn('OK (version 0.1.0~beta.1)', checked.stdout)

    def test_actual_loader_rejects_a_version_spoofing_shell_script(self):
        path = 'usr/bin/tuna-shell-gtk'
        self.reject(data=replace(self.data, path, member(path,
                    '#!/bin/sh\nprintf "tuna-shell-gtk 0.1.0-beta.1\\n"\n', mode=0o755)),
                    reason='tuna-shell-gtk ELF loader check failed')

    def test_greeter_unit_must_start_the_greeter_compositor(self):
        self.reject(data=replace(self.data, GREETER_UNIT, member(GREETER_UNIT,
                    '[Service]\nExecStart=/usr/bin/gnome-shell --mode=gdm\n')),
                    reason='tuna-greeter.service does not start the greeter compositor')

    def test_initial_setup_unit_must_start_the_initial_setup_compositor(self):
        # #1430: never GNOME Shell, and never the full Tuna shell, for the
        # account-creating gnome-initial-setup user.
        self.reject(data=replace(self.data, INITIAL_SETUP_UNIT, member(INITIAL_SETUP_UNIT,
                    '[Service]\nExecStart=/usr/bin/tuna-compositor\n')),
                    reason='tuna-initial-setup.service does not start the initial-setup compositor')

    def test_package_without_the_identity_service_is_rejected(self):
        for path in ('usr/bin/tuna-identityd', IDENTITY_UNIT, IDENTITY_ACTIVATION):
            with self.subTest(path=path):
                self.reject(data=replace(self.data, path), reason='missing ' + path)

    def test_identity_service_files_must_be_regular(self):
        for path in (IDENTITY_UNIT, IDENTITY_ACTIVATION):
            with self.subTest(path=path):
                self.reject(data=replace(self.data, path, member(path, kind=tarfile.DIRTYPE, mode=0o755)),
                            reason='invalid required file ' + path)

    def test_identity_unit_and_activation_file_must_name_the_packaged_service(self):
        # #1547: a wrong command, bus name or unit leaves WhoAmI unanswered.
        for path, line, wrong, reason in (
                (IDENTITY_UNIT, 'ExecStart=/usr/bin/tuna-identityd', 'ExecStart=/usr/libexec/tuna-identityd',
                 'tuna-identityd.service does not start the packaged daemon'),
                (IDENTITY_UNIT, 'BusName=org.tunaos.Identity1', 'BusName=org.tunaos.Identity2',
                 'tuna-identityd.service does not own org.tunaos.Identity1'),
                (IDENTITY_ACTIVATION, 'Name=org.tunaos.Identity1', 'Name=org.tunaos.Identity2',
                 'org.tunaos.Identity1.service does not activate org.tunaos.Identity1'),
                (IDENTITY_ACTIVATION, 'SystemdService=tuna-identityd.service', 'SystemdService=other.service',
                 'org.tunaos.Identity1.service does not start tuna-identityd.service')):
            with self.subTest(wrong=wrong):
                lines = next(body for item, body in self.data
                             if item.name.removeprefix('./') == path).decode().splitlines()
                self.assertEqual(lines.count(line), 1)
                content = '\n'.join(wrong if text == line else text for text in lines) + '\n'
                self.reject(data=replace(self.data, path, member(path, content)), reason=reason)

    def test_package_never_enables_or_activates_the_cloud_drive_service(self):
        for added, reason in (
                (member('usr/share/dbus-1/services/org.tuna.CloudDrive.service',
                        '[D-BUS Service]\nName=org.tuna.CloudDrive\nExec=/usr/bin/tuna-clouddrive\n'),
                 'the package must not activate org.tuna.CloudDrive over D-Bus'),
                (member('usr/lib/systemd/user/graphical-session.target.wants/tuna-clouddrive.service'),
                 'the package must not enable tuna-clouddrive.service')):
            with self.subTest(reason=reason):
                self.reject(data=self.data + [added], reason=reason)

    def test_package_never_enables_initial_setup_itself(self):
        active = 'usr/lib/systemd/user/gnome-session@gnome-initial-setup.target.d/gnome-initial-setup.conf'
        self.reject(data=self.data + [member(active, (ROOT / 'share/initial-setup/gnome-initial-setup.conf').read_text())],
                    reason='the package must not install an active gnome-initial-setup drop-in')

    def test_package_never_enables_the_login_screen_itself(self):
        active = 'usr/lib/systemd/user/gnome-session@gnome-login.target.d/gnome-login.session.conf'
        self.reject(data=self.data + [member(active, (ROOT / 'share/greeter/gnome-login.session.conf').read_text())],
                    reason='the package must not install an active gnome-login drop-in')

    def test_current_asset_aliases_and_same_directory_link_chain_are_valid(self):
        aliases = [member('usr/share/tuna-desktop/alias-source', 'current asset\n'),
                   member('usr/share/tuna-desktop/alias-one', kind=tarfile.SYMTYPE, target='alias-source'),
                   member('usr/share/tuna-desktop/alias-two', kind=tarfile.SYMTYPE, target='alias-one')]
        result = self.check(self.data + aliases)
        self.assertEqual(result.returncode, 0, result.stderr)
        shipped = {item.name.removeprefix('./'): item.linkname for item, _ in self.data if item.issym()}
        self.assertEqual(shipped, {
            'usr/share/tuna-desktop/icons/Adwaita/cursors_scalable/move': 'default',
            'usr/share/tuna-desktop/icons/Adwaita/cursors_scalable/dnd-ask': 'context-menu',
        })

    def test_forbidden_old_binaries_extra_session_pam_and_directories(self):
        for path in ('usr/bin/roost-session', 'usr/bin/roost-compositor',
                     'usr/bin/ROOST-shell', 'usr/share/wayland-sessions/roost-extra.desktop',
                     'etc/pam.d/roost-unlock', 'usr/share/roost',
                     'usr/share/wayland-sessions/roost.desktop.bak'):
            for kind in (tarfile.REGTYPE, tarfile.SYMTYPE, tarfile.DIRTYPE):
                with self.subTest(path=path, kind=kind):
                    self.reject(data=self.data + [member(path, 'forbidden\n', kind=kind, target='tuna-session')],
                                reason='forbidden-legacy-path')

    def test_missing_each_current_or_transition_file_is_rejected(self):
        for path in (SESSION, OLD_SESSION, PAM, FP_PAM, OLD_PAM, PASSKEY_HOOK):
            with self.subTest(path=path):
                self.reject(data=replace(self.data, path), reason='transition-file-missing')

    def test_transition_regular_file_and_mode_requirements(self):
        for path in (SESSION, OLD_SESSION, PAM, FP_PAM, OLD_PAM, PASSKEY_HOOK):
            for kind in (tarfile.SYMTYPE, tarfile.DIRTYPE, tarfile.LNKTYPE, tarfile.FIFOTYPE):
                with self.subTest(path=path, kind=kind):
                    self.reject(data=replace(self.data, path, member(path, kind=kind, target='tuna-lock')),
                                reason='transition-regular-mode' if kind in (tarfile.SYMTYPE, tarfile.DIRTYPE) else 'archive-entry-type')
            for mode in (0o600, 0o664, 0o644 if path == PASSKEY_HOOK else 0o755, 0o4644):
                with self.subTest(path=path, mode=oct(mode)):
                    self.reject(data=replace(self.data, path, member(path, 'content\n', mode=mode)),
                                reason='transition-regular-mode')

    def test_desktop_and_pam_content_are_exact(self):
        for path in (SESSION, OLD_SESSION):
            original = DESKTOP + ('NoDisplay=true\n' if path == OLD_SESSION else '')
            mutations = (original.replace('Exec=tuna-session', 'Exec=roost-session'),
                         original.replace('TryExec=tuna-session', 'TryExec=/bin/true'),
                         original.replace('DesktopNames=Tuna;GNOME;', 'DesktopNames=Roost;'),
                         original.replace('X-GDM-SessionRegisters=true', 'X-GDM-SessionRegisters=false'),
                         original + 'Hidden=true\n', original + 'Exec=tuna-session\n',
                         original.replace('[Desktop Entry]', '[Other]'),
                         original + '[Desktop Action Launch]\nExec=tuna-session\n')
            for content in mutations:
                with self.subTest(path=path, content=content):
                    self.reject(data=replace(self.data, path, member(path, content)), reason='transition-')
        for content in (DESKTOP, DESKTOP + 'NoDisplay=false\n', DESKTOP + 'NoDisplay=true\nX-Extra=true\n'):
            with self.subTest(legacy_visibility=content):
                self.reject(data=replace(self.data, OLD_SESSION, member(OLD_SESSION, content)), reason='transition-legacy-desktop-content')
        for path in (PAM, OLD_PAM):
            for content in ('auth include login\n', 'auth include system-auth\naccount include login\n',
                            'auth include login\naccount include login extra\n',
                            PAM_TEXT + 'auth sufficient pam_permit.so\n', 'account include login\nauth include login\n'):
                with self.subTest(path=path, content=content):
                    self.reject(data=replace(self.data, path, member(path, content)), reason='transition-pam-content')
        for content in (PAM_TEXT, 'auth required pam_fprintd.so\n', 'auth sufficient pam_fprintd.so\naccount include login\n',
                        'auth required pam_fprintd.so\naccount include system-auth\n',
                        FP_PAM_TEXT + 'auth sufficient pam_permit.so\n',
                        'account include login\nauth required pam_fprintd.so\n'):
            with self.subTest(path=FP_PAM, content=content):
                self.reject(data=replace(self.data, FP_PAM, member(FP_PAM, content)), reason='transition-pam-content')

    def test_transition_text_is_bounded_and_utf8(self):
        for content in (b'', b'x' * (16 * 1024 + 1), b'\xff'):
            with self.subTest(content_size=len(content)):
                self.reject(data=replace(self.data, OLD_PAM, member(OLD_PAM, content)),
                            reason='transition-text-bound' if content != b'\xff' else 'original archive rejected')

    def test_exact_conffiles_and_no_maintainer_hooks(self):
        for content in ('', '/etc/pam.d/tuna-lock\n', '/etc/pam.d/roost-lock\n',
                        '/etc/pam.d/tuna-lock\n/etc/pam.d/roost-lock\n',
                        '/etc/pam.d/tuna-lock\n/etc/pam.d/tuna-lock-fingerprint\n',
                        '/etc/pam.d/tuna-lock\n/etc/pam.d/tuna-lock\n/etc/pam.d/roost-lock\n',
                        CONFFILES + '/etc/extra\n',
                        'etc/pam.d/tuna-lock\n/etc/pam.d/tuna-lock-fingerprint\n/etc/pam.d/roost-lock\n',
                        CONFFILES + '\n',
                        '/etc/pam.d/tuna-lock\n/etc/pam.d/tuna-lock-fingerprint remove-on-upgrade\n/etc/pam.d/roost-lock\n'):
            with self.subTest(content=content):
                self.reject(control=replace(self.control, 'conffiles', member('conffiles', content)),
                            reason='transition-text-bound' if not content else 'transition-conffiles')
        self.reject(control=replace(self.control, 'conffiles'), reason='transition-conffiles')
        for kind, mode in ((tarfile.SYMTYPE, 0o644), (tarfile.REGTYPE, 0o600),
                           (tarfile.REGTYPE, 0o664)):
            with self.subTest(conffile_kind=kind, mode=mode):
                self.reject(control=replace(self.control, 'conffiles', member('conffiles', CONFFILES, kind, mode)), reason='transition-regular-mode')
        for hook in ('preinst', 'postinst', 'prerm', 'postrm', 'config', 'triggers'):
            with self.subTest(hook=hook):
                self.reject(control=self.control + [member(hook, '#!/bin/sh\nexit 0\n', mode=0o755)], reason='transition-lifecycle-hook')

    def test_original_ambiguous_paths_are_rejected_without_normalization(self):
        for path in ('/usr/share/extra', '../outside', '././usr/share/extra',
                     'usr/../outside', 'usr//share/extra', 'usr/./share/extra',
                     'usr\\share\\extra', 'usr/share/extra\nname', 'usr/share/extra\x7f'):
            for kind in ('data', 'control'):
                with self.subTest(path=path, archive=kind):
                    baseline = self.data if kind == 'data' else self.control
                    self.reject(**{kind: baseline + [member(path, 'payload\n')]}, reason='archive-path-ambiguous')
        self.reject(data=self.data + [member('usr/share/extra//', kind=tarfile.DIRTYPE)], reason='archive-path-ambiguous')

    def test_duplicate_paths_include_dot_prefix_and_bridge(self):
        for name in (OLD_SESSION, './' + OLD_SESSION, 'usr/bin/tuna-session', './usr/bin/tuna-session'):
            with self.subTest(name=name):
                self.reject(data=self.data + [member(name, DESKTOP + 'NoDisplay=true\n')], reason='archive-path-duplicate')
        self.reject(control=self.control + [member('conffiles', CONFFILES)], reason='archive-path-duplicate')

    def test_required_transition_ancestors_reject_group_or_other_writes(self):
        for path in ('etc', 'etc/pam.d', 'usr', 'usr/share', 'usr/share/wayland-sessions'):
            for mode in (0o775, 0o757, 0o777, 0o1777):
                with self.subTest(path=path, mode=oct(mode)):
                    self.reject(data=replace(self.data, path, member(path, kind=tarfile.DIRTYPE, mode=mode)),
                                reason='transition-parent-writable')

    def test_non_directory_ancestor_rejected_in_either_archive_order(self):
        for kind in (tarfile.REGTYPE, tarfile.SYMTYPE):
            entries = [member('usr/share/alias-parent', 'parent', kind=kind, target='tuna-desktop'),
                       member('usr/share/alias-parent/child', 'child')]
            for ordered in (entries, entries[::-1]):
                with self.subTest(kind=kind, child_first=ordered is not entries):
                    self.reject(data=self.data + ordered, reason='archive-parent-not-directory')

    def test_dangling_escaping_and_cyclic_asset_links_rejected(self):
        for target in ('missing', '/etc/passwd', '../../outside', 'sub/../outside',
                       'sub//file', '././missing', ''):
            with self.subTest(target=target):
                self.reject(data=self.data + [member('usr/share/alias', kind=tarfile.SYMTYPE, target=target)], reason='archive-')
        for links in ([('one', 'one')], [('one', 'two'), ('two', 'one')],
                      [('one', 'two'), ('two', 'missing')]):
            with self.subTest(links=links):
                self.reject(data=self.data + [member('usr/share/' + name, kind=tarfile.SYMTYPE, target=target) for name, target in links],
                            reason='archive-link-dangling-or-cycle')

    def test_malformed_tar_and_unsupported_entries_fail_actual_checker(self):
        for payload in (b'not a tar', b''):
            path = self.root / 'malformed.deb'
            path.write_bytes(deb_bytes(payload, tar_bytes(self.control)))
            result = subprocess.run([str(SCRIPT), str(path)], text=True, capture_output=True, timeout=30)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn('archive ownership rejected', result.stderr)
        for kind in (tarfile.LNKTYPE, tarfile.CHRTYPE, tarfile.BLKTYPE, tarfile.FIFOTYPE):
            with self.subTest(kind=kind):
                self.reject(data=self.data + [member('usr/share/special', kind=kind, target='tuna-desktop')], reason='archive-entry-type')

    def test_direct_archive_entry_and_text_bounds_use_real_tar(self):
        # Unit boundary checks supplement (never replace) genuine checker cases.
        for raw, kind in ((b'', 'data'), (tar_bytes([member('file', 'x')]), 'unknown')):
            with self.subTest(kind=kind), self.assertRaisesRegex(ValueError, 'archive-bounds'):
                M.archive_index(raw, kind)
        raw = tar_bytes([member(f'file-{number}', 'x') for number in range(4097)])
        with self.assertRaisesRegex(ValueError, 'archive-entry-bound'):
            M.archive_index(raw, 'data')

    def test_actual_arch_package_stages_regular_bridge_and_declares_exact_backup(self):
        source = self.root / 'arch-source'
        source.mkdir()
        for entry in ROOT.iterdir():
            if entry.name not in ('scripts', 'runa'):
                (source / entry.name).symlink_to(entry)
        stub_scripts(source)
        subprocess.run(['sh', '-c', RUNA_SETUP_STUB], cwd=source, check=True)
        target = self.root / 'arch-target/release'
        target.mkdir(parents=True)
        for name in (*BINS, 'tuna-extensions', 'tuna-mcp', 'tuna-dictation-engine', 'tuna-crash-agent',
                     'tuna-portal-accounts', 'tuna-read-aloud', 'tuna-login-passkeys', 'libtuna_speaker_dsp.so', 'libtuna_mic_dsp.so'):
            shutil.copyfile(self.elf, target / name)
        stage = self.root / 'arch-stage'
        stage.mkdir()
        result = subprocess.run(['bash', '-euc', '''source "$1"
printf '%s\n' "${backup[@]}"
test -z "${install:-}"
package
''', 'fixture', str(ROOT / 'packaging/arch/PKGBUILD')],
            env=dict(os.environ, TUNA_LOCAL_SRC=str(source), CARGO_TARGET_DIR=str(target.parent),
                     pkgdir=str(stage), srcdir=str(self.root)), text=True, capture_output=True, timeout=30, umask=0o002)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.splitlines(),
                         ['etc/pam.d/tuna-lock', 'etc/pam.d/tuna-lock-fingerprint',
                          'etc/pam.d/tuna-lock-smartcard', 'etc/pam.d/roost-lock'])
        for name in ('usr', 'usr/share', 'usr/share/wayland-sessions', 'etc', 'etc/pam.d'):
            self.assertEqual((stage / name).stat().st_mode & 0o7777, 0o755, name)
        self.assertEqual({str(path.relative_to(stage)) for path in stage.rglob('*') if 'roost' in path.name.lower()},
                         {OLD_SESSION, OLD_PAM})
        self.assertEqual((stage / SETTINGS_ENTRY).read_text(), SETTINGS_TEXT)
        for name in (OLD_SESSION, OLD_PAM, PAM, FP_PAM):
            path = stage / name
            self.assertTrue(path.is_file())
            self.assertFalse(path.is_symlink())
            self.assertEqual(path.stat().st_mode & 0o7777, 0o644)
        self.assertEqual((stage / OLD_SESSION).read_text(), DESKTOP + 'NoDisplay=true\n')
        for name, expected in ((OLD_PAM, [['auth', 'include', 'login'], ['account', 'include', 'login']]),
                               (PAM, [['auth', 'include', 'login'], ['account', 'include', 'login']]),
                               (FP_PAM, [['auth', 'required', 'pam_fprintd.so'], ['account', 'include', 'login']])):
            rules = [line.split() for line in (stage / name).read_text().splitlines() if line.strip() and not line.startswith('#')]
            self.assertEqual(rules, expected, name)

    def test_arch_package_requires_helper_interpreter_and_keeps_geoclue_optional(self):
        result = subprocess.run(['bash', '-euc', '''source "$1"
printf 'depends %s\n' "${depends[@]}"
printf 'optdepends %s\n' "${optdepends[@]%%:*}"
''', 'fixture', str(ROOT / 'packaging/arch/PKGBUILD')],
            env=dict(os.environ, TUNA_LOCAL_SRC=str(ROOT)), text=True, capture_output=True, timeout=30)
        self.assertEqual(result.returncode, 0, result.stderr)
        lines = result.stdout.splitlines()
        # The shipped tuna-geoclue-agent-policy needs python; GeoClue stays
        # optional because the shell's location agent runs without it.
        self.assertIn('depends python', lines)
        self.assertIn('optdepends geoclue', lines)
        self.assertNotIn('depends geoclue', lines)
        # In-tree extensions that declare dbus-talk do not start without it.
        self.assertIn('depends xdg-dbus-proxy', lines)
        self.assertNotIn('optdepends xdg-dbus-proxy', lines)
        # tuna-assisted's encoder: videoconvert, vp8enc and vp8dec are required.
        for name in ('gstreamer', 'gst-plugins-base', 'gst-plugins-good'):
            self.assertIn('depends ' + name, lines)
        self.assertNotIn('optdepends gst-plugins-good', lines)
        # Its video source, pipewiresrc.
        self.assertIn('depends gst-plugin-pipewire', lines)


if __name__ == '__main__':
    unittest.main()
