#!/usr/bin/env python3
"""The workflows' cosign is the one the verifier accepts and try-tuna downloads.

A dependency update that moves `cosign-release` alone otherwise passes the
pull request and stops marlin-vm on main (#366).
"""
from pathlib import Path
import re
import sys
import unittest

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'scripts/lib'))
import vm_gnome_reference  # noqa: E402

WORKFLOW_PIN = re.compile(r'''^\s*cosign-release:\s*['"]?([^\s'"#]+)''', re.MULTILINE)
DOWNLOAD_PIN = re.compile(r'github\.com/sigstore/cosign/releases/download/(v[0-9.]+)/')


class CosignPinTest(unittest.TestCase):
    def test_workflows_install_the_verifiers_and_the_downloaded_cosign(self):
        source = (ROOT / 'scripts/lib/try_tuna_desktop.py').read_text()
        downloads = DOWNLOAD_PIN.findall(source)
        self.assertTrue(downloads, 'try_tuna_desktop.py names no cosign download')
        pins = [(path.name, version)
                for path in sorted((ROOT / '.github/workflows').glob('*.yml'))
                for version in WORKFLOW_PIN.findall(path.read_text())]
        self.assertTrue(pins, 'no workflow pins cosign-release')
        expected = vm_gnome_reference.COSIGN_VERSION
        self.assertEqual(set(downloads), {expected})
        self.assertEqual([pin for pin in pins if pin[1] != expected], [],
                         f'workflows must install cosign {expected}')


if __name__ == '__main__':
    unittest.main()
