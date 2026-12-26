#!/usr/bin/env python3
"""scripts/check-assist-install on a fake installed tree built from share/."""
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import unittest
from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / 'scripts/check-assist-install'
UNIT = 'usr/lib/systemd/user/tuna-assisted.service'
ACTIVATION = 'usr/share/dbus-1/services/org.tunaos.Assist1.service'
BINARY = 'usr/bin/tuna-assisted'
APP = 'usr/bin/tuna-assist-app'
DESKTOP = 'usr/share/applications/org.tunaos.AssistApp.desktop'
LINE = 'attended-help service: installed, not enabled'


class CheckAssistInstall(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        for path, source in ((UNIT, 'share/systemd/user/tuna-assisted.service'),
                             (ACTIVATION, 'share/dbus-1/services/org.tunaos.Assist1.service'),
                             (DESKTOP, 'share/applications/org.tunaos.AssistApp.desktop')):
            (self.root / path).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT / source, self.root / path)
            (self.root / path).chmod(0o644)
        (self.root / BINARY).parent.mkdir(parents=True)
        (self.root / BINARY).write_text('#!/bin/sh\n')
        (self.root / BINARY).chmod(0o755)
        (self.root / APP).write_text('#!/bin/sh\n')
        (self.root / APP).chmod(0o755)

    def check(self, owner=None):
        owner = os.getuid() if owner is None else owner
        return subprocess.run([sys.executable, '-I', str(SCRIPT), '--root', str(self.root),
                               '--owner', str(owner)], text=True, capture_output=True, timeout=30)

    def refused(self, reason, **kwargs):
        result = self.check(**kwargs)
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn(reason, result.stderr)
        self.assertNotIn(LINE, result.stdout)

    def add(self, path, text=''):
        (self.root / path).parent.mkdir(parents=True, exist_ok=True)
        (self.root / path).write_text(text)

    def test_the_shipped_files_pass(self):
        result = self.check()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.splitlines(), [LINE])

    def test_the_binary_must_be_the_owners_unwritable_regular_file(self):
        self.refused('not owned by', owner=os.getuid() + 1)
        for mode in (0o775, 0o757, 0o644):
            (self.root / BINARY).chmod(mode)
            self.refused('mode')
        (self.root / BINARY).unlink()
        self.refused('missing')
        self.add('usr/libexec/real')
        (self.root / BINARY).symlink_to(self.root / 'usr/libexec/real')
        self.refused('not a regular file')

    def test_the_host_app_must_be_installed_as_the_services_binary_is(self):
        self.add('usr/libexec/real')
        (self.root / APP).chmod(0o775)
        self.refused('tuna-assist-app has mode')
        (self.root / APP).unlink()
        self.refused('tuna-assist-app is missing')
        (self.root / APP).symlink_to(self.root / 'usr/libexec/real')
        self.refused('tuna-assist-app is not a regular file')

    def test_the_apps_desktop_file_runs_it_and_is_shown(self):
        saved = (self.root / DESKTOP).read_text()
        for old, new in (('Exec=tuna-assist-app', 'Exec=sh'), ('Type=Application', 'Type=Link')):
            with self.subTest(new=new):
                self.assertIn(old, saved)
                (self.root / DESKTOP).write_text(saved.replace(old, new))
                self.refused('org.tunaos.AssistApp.desktop must set')
        for hidden in ('NoDisplay=true', 'NoDisplay=false', 'Hidden=true', 'OnlyShowIn=Tuna;'):
            with self.subTest(hidden=hidden):
                (self.root / DESKTOP).write_text(saved + hidden + '\n')
                self.refused('must not hide the app from the app grid')
        (self.root / DESKTOP).write_text(saved)
        (self.root / DESKTOP).unlink()
        self.refused('org.tunaos.AssistApp.desktop is missing')

    def test_activation_and_unit_must_name_the_installed_binary(self):
        for path, old, new in ((ACTIVATION, 'Exec=/usr/bin/tuna-assisted', 'Exec=/usr/libexec/w'),
                               (ACTIVATION, 'SystemdService=tuna-assisted.service', ''),
                               (UNIT, 'ExecStart=/usr/bin/tuna-assisted', 'ExecStart=/bin/sh'),
                               (UNIT, 'BusName=org.tunaos.Assist1', '')):
            with self.subTest(path=path, new=new):
                saved = (self.root / path).read_text()
                self.assertIn(old, saved)
                (self.root / path).write_text(saved.replace(old, new))
                self.refused(path.rsplit('/', 1)[1])
                (self.root / path).write_text(saved)

    def test_nothing_may_enable_or_start_it(self):
        for path, text in (
                ('etc/systemd/user/graphical-session.target.wants/tuna-assisted.service', ''),
                ('usr/lib/systemd/user/tuna-session.target', '[Unit]\nWants=a.service tuna-assisted.service\n'),
                ('usr/lib/systemd/user/tuna-assisted.socket', '[Socket]\n'),
                ('etc/xdg/autostart/help.desktop', '[Desktop Entry]\nExec=tuna-assisted\n'),
                ('usr/share/dbus-1/services/other.service', '[D-BUS Service]\nName=org.tunaos.Assist1\n')):
            with self.subTest(path=path):
                self.add(path, text)
                self.refused(path.rsplit('/', 1)[1])
                (self.root / path).unlink()
        with (self.root / UNIT).open('a') as unit:
            unit.write('[Install]\nWantedBy=default.target\n')
        self.refused('[Install]')

    def test_a_udp_socket_of_the_service_is_seen(self):
        loader = SourceFileLoader('check_assist_install', str(SCRIPT))
        module = module_from_spec(spec_from_loader(loader.name, loader))
        loader.exec_module(module)
        before = module.udp_sockets(os.getpid())
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as udp:
            udp.bind(('127.0.0.1', 0))
            self.assertEqual(len(module.udp_sockets(os.getpid())), len(before) + 1)


if __name__ == '__main__':
    unittest.main()
