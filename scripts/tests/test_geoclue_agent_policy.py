"""Real native-database controls, not signed-image or GeoClue runtime proof.

These tests install a declared synthetic package into a private pacman root.
They execute genuine pacman/pacman-conf against its real configured database;
there is no mocked command output or alternate production trust path. Root is
needed only for the helper's genuine root-owned metadata checks.
"""
import importlib.machinery
import importlib.util
import io
import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import tarfile
import tempfile
import unittest
from unittest import mock


SOURCE = Path(__file__).resolve().parents[2] / 'packaging/marlin/tuna-geoclue-agent-policy'
LOADER = importlib.machinery.SourceFileLoader('geoclue_native_policy_controls', str(SOURCE))
SPEC = importlib.util.spec_from_loader(LOADER.name, LOADER)
POLICY = importlib.util.module_from_spec(SPEC)
LOADER.exec_module(POLICY)
PACMAN = shutil.which('pacman')
PACMAN_CONF = shutil.which('pacman-conf')
ORIGINAL = b'[agent]\nwhitelist=gnome-shell;geoclue-demo-agent;\n\n[org.gnome.Maps]\nallowed=false\n'


@unittest.skipUnless(os.geteuid() == 0 and PACMAN and PACMAN_CONF,
                     'real pacman/pacman-conf plus root-owned isolated metadata required')
class ConfiguredPacmanDatabaseControls(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory(prefix='tuna-geoclue-native-db-')
        self.addCleanup(self.directory.cleanup)
        self.work = Path(self.directory.name)
        self.root = self.work / 'root'
        self.database = self.work / 'usr/lib/sysimage/lib/pacman'
        for path in (self.root, self.database, self.work / 'cache', self.work / 'bin'):
            path.mkdir(parents=True)
        self.config = self.work / 'pacman.conf'
        self.config.write_text('[options]\nRootDir = ' + str(self.root) + '\nDBPath = '
                               + str(self.database) + '\nLogFile = ' + str(self.work / 'pacman.log')
                               + '\nCacheDir = ' + str(self.work / 'cache')
                               + '\nArchitecture = auto\nSigLevel = Never\n')
        # SigLevel applies only to this explicitly synthetic regression package
        # and private database; production helper invocations never alter it.
        self.environment = dict(os.environ)
        self.environment['PATH'] = str(self.work / 'bin') + os.pathsep + os.environ['PATH']
        self.original_path = os.environ['PATH']
        os.environ['PATH'] = self.environment['PATH']
        self.addCleanup(os.environ.__setitem__, 'PATH', self.original_path)
        executable = self.work / 'bin/pacman'
        executable.write_text('#!/bin/sh\nif [ "$1" = -Qqo ]; then\n'
                              '  exec ' + shlex.quote(PACMAN) + ' --config ' + shlex.quote(str(self.config))
                              + ' "$1" ' + shlex.quote(str(self.root)) + '"$2"\nfi\nexec '
                              + shlex.quote(PACMAN) + ' --config ' + shlex.quote(str(self.config)) + ' "$@"\n')
        executable.chmod(0o755)
        executable = self.work / 'bin/pacman-conf'
        executable.write_text('#!/bin/sh\nexec ' + shlex.quote(PACMAN_CONF) + ' --config '
                              + shlex.quote(str(self.config)) + ' "$@"\n')
        executable.chmod(0o755)

    def install(self, *, name='geoclue', backup=True, policy=True):
        archive = self.work / (name + '-1.0-1-any.pkg.tar.gz')
        filename = 'etc/geoclue/geoclue.conf' if policy else 'usr/share/geoclue-control'
        metadata = ('pkgname = ' + name + '\npkgbase = ' + name
                    + '\npkgver = 1.0-1\npkgdesc = declared synthetic native database control\n'
                    'builddate = 1\npackager = native metadata regression\nsize = '
                    + str(len(ORIGINAL)) + '\narch = any\nlicense = GPL\n')
        if backup and policy:
            metadata += 'backup = ' + filename + '\n'
        with tarfile.open(archive, 'w:gz') as stream:
            for path, raw in (('.PKGINFO', metadata.encode()), (filename, ORIGINAL)):
                info = tarfile.TarInfo(path)
                info.size, info.mode, info.uid, info.gid = len(raw), 0o644, 0, 0
                stream.addfile(info, io.BytesIO(raw))
        subprocess.run([PACMAN, '--config', str(self.config), '-U', '--noconfirm', str(archive)],
                       check=True, text=True, capture_output=True, env=self.environment, timeout=15)

    def test_actual_relocated_database_admits_only_its_original_config(self):
        self.install()
        observed = POLICY.vendor_package(ORIGINAL)
        self.assertEqual(observed['database_path'], str(self.database))
        self.assertEqual(observed['backend'], 'pacman')
        self.assertEqual(observed['identity'], 'geoclue 1.0-1')
        self.assertEqual(observed['original_digest_algorithm'], 'md5')

    def test_admin_changed_bytes_fail_against_actual_native_backup_digest(self):
        self.install()
        with self.assertRaisesRegex(RuntimeError, 'administrator-modified'):
            POLICY.vendor_package(ORIGINAL + b'\n[agent]\nwhitelist=tuna-shell;\n')

    def test_another_actual_package_owner_cannot_replace_geoclue(self):
        self.install(policy=False)
        self.install(name='another-native-owner')
        with self.assertRaisesRegex(RuntimeError, 'another package owner'):
            POLICY.vendor_package(ORIGINAL)

    def test_missing_actual_package_backup_metadata_is_not_a_checksum_pass(self):
        self.install(backup=False)
        with self.assertRaisesRegex(RuntimeError, 'backup metadata|conffile digest unavailable'):
            POLICY.vendor_package(ORIGINAL)

    def test_mutable_configured_native_database_is_refused(self):
        self.install()
        self.database.chmod(0o777)
        with self.assertRaisesRegex(RuntimeError, 'immutable root-owned metadata'):
            POLICY.vendor_package(ORIGINAL)


class ImageBuildVendorControls(unittest.TestCase):
    """`--image-build-vendor`: images built without a package database
    (BuildStream images such as Ohio) take the build's own geoclue.conf as
    the vendor default and write below a staging root (tuna-desktop #1498).
    These need no root: a build sandbox stages hard-linked, mapped files."""

    def setUp(self):
        self.directory = tempfile.TemporaryDirectory(prefix='tuna-geoclue-image-build-')
        self.addCleanup(self.directory.cleanup)
        work = Path(self.directory.name)
        self.build_root = work / 'sysroot'
        self.destdir = work / 'install-root'
        self.destdir.mkdir()
        main = self.build_root / 'etc/geoclue/geoclue.conf'
        main.parent.mkdir(parents=True)
        main.write_bytes(ORIGINAL)
        main.chmod(0o644)
        self.main = main
        for name, value in (('MAIN', main), ('DIRECTORY', main.parent / 'conf.d'),
                            ('OUTPUT', main.parent / 'conf.d/00-tuna-desktop-agent.conf'),
                            ('RECEIPT', self.build_root / 'usr/share/tuna-desktop/geoclue-agent-policy.json')):
            patcher = mock.patch.object(POLICY, name, value)
            patcher.start()
            self.addCleanup(patcher.stop)

    def staged_install(self):
        raw = POLICY.staged(POLICY.MAIN)
        with mock.patch.object(POLICY, 'native_backend', return_value=None):
            package = POLICY.image_build_vendor(raw)
        return POLICY.write_policy(raw, package, self.destdir, POLICY.staged)

    def installed(self, path):
        return self.destdir / path.relative_to('/')

    def test_the_build_s_own_vendor_list_gains_tuna_shell_in_the_staging_root(self):
        generated = self.staged_install()
        fragment = self.installed(POLICY.OUTPUT)
        self.assertEqual(fragment.read_bytes(), generated)
        self.assertIn(b'whitelist=gnome-shell;geoclue-demo-agent;tuna-shell;\n', generated)
        self.assertEqual(fragment.stat().st_mode & 0o777, 0o644)
        self.assertFalse(POLICY.OUTPUT.exists(), 'the build root is never written')
        receipt = json.loads(self.installed(POLICY.RECEIPT).read_text())
        self.assertEqual(receipt['package']['backend'], 'image-build')
        self.assertEqual(receipt['package']['original_digest_algorithm'], 'sha256')
        self.assertEqual(receipt['vendor_agents'], ['gnome-shell', 'geoclue-demo-agent'])
        self.assertEqual(receipt['effective_agents'],
                         ['gnome-shell', 'geoclue-demo-agent', 'tuna-shell'])
        self.assertEqual([entry['path'] for entry in receipt['files']], [str(POLICY.OUTPUT)])

    def test_a_rerun_over_the_same_fragment_is_idempotent(self):
        first = self.staged_install()
        self.assertEqual(self.staged_install(), first)

    def test_a_native_package_database_refuses_the_image_build_path(self):
        with mock.patch.object(POLICY, 'native_backend', return_value='rpm'):
            with self.assertRaisesRegex(RuntimeError, 'native rpm package database present'):
                POLICY.image_build_vendor(ORIGINAL)

    def test_hard_linked_staged_vendor_file_is_accepted(self):
        os.link(self.main, self.main.with_name('content-store-link'))
        self.assertEqual(POLICY.staged(self.main), ORIGINAL)
        with self.assertRaisesRegex(RuntimeError, 'unsafe original'):
            POLICY.immutable(self.main)

    def test_writable_or_linked_staged_vendor_file_is_refused(self):
        self.main.chmod(0o666)
        with self.assertRaisesRegex(RuntimeError, 'unsafe staged'):
            POLICY.staged(self.main)
        self.main.chmod(0o644)
        link = self.main.with_name('link.conf')
        link.symlink_to(self.main)
        with self.assertRaisesRegex(RuntimeError, 'unsafe staged'):
            POLICY.staged(link)

    def test_a_later_build_root_fragment_that_drops_tuna_is_preserved_not_bypassed(self):
        POLICY.DIRECTORY.mkdir(mode=0o755)
        later = POLICY.DIRECTORY / '50-site.conf'
        later.write_text('[agent]\nwhitelist=gnome-shell;\n')
        later.chmod(0o644)
        with self.assertRaisesRegex(RuntimeError, 'excludes Tuna'):
            self.staged_install()
        self.assertFalse(self.installed(POLICY.OUTPUT).exists())

    def test_a_different_existing_staged_fragment_is_not_overwritten(self):
        fragment = self.installed(POLICY.OUTPUT)
        fragment.parent.mkdir(parents=True)
        fragment.parent.chmod(0o755)
        fragment.write_text('[agent]\nwhitelist=tuna-shell;\n')
        fragment.chmod(0o644)
        with self.assertRaisesRegex(RuntimeError, 'differs'):
            self.staged_install()

    def test_destdir_must_be_absolute(self):
        self.assertEqual(POLICY.arguments([]).destdir, Path('/'))
        options = POLICY.arguments(['--image-build-vendor', '--destdir', str(self.destdir)])
        self.assertTrue(options.image_build_vendor)
        with mock.patch('sys.stderr', io.StringIO()):
            for bad in ('relative/root', '/tmp/../etc'):
                with self.assertRaises(SystemExit):
                    POLICY.arguments(['--destdir', bad])


if __name__ == '__main__':
    unittest.main()
