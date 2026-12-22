#!/usr/bin/env python3
"""Uploads of already-compressed files skip zip compression (#2103).

actions/upload-artifact deflates at level 6 by default, which costs time and
saves nothing on a .zst, .xz or .gz. Every step in .github/workflows whose
path list names only such files must set `compression-level: 0`. A path that
names a directory says nothing about its contents, so the directories whose
producing step writes only compressed files are listed in COMPRESSED_DIRS.
"""
import re
import unittest
from pathlib import Path

WORKFLOWS = Path(__file__).resolve().parents[2] / '.github/workflows'
# A .deb is an ar archive of compressed tars; a plain .tar is not compressed.
COMPRESSED = re.compile(r'\.(?:zst|xz|gz|tgz|tar\.[a-z0-9]+|zip|oci|raw|img|deb)$')
COMPRESSED_DIRS = {
    # (workflow, path): what the producing step writes there.
    ('ci.yml', 'package-artifacts/'): 'the tuna-release .deb',
    ('ci.yml', 'arch-artifacts/'): 'the makepkg .pkg.tar.zst',
}


def indent(line):
    return len(line) - len(line.lstrip(' '))


def scalar(text):
    return re.sub(r'\s+#.*$', '', text).strip().strip('\'"')


def uploads(text):
    """(line number, paths, compression-level or None) per upload-artifact step.

    Reads the YAML by indentation: the runner images' python3 need not have
    PyYAML."""
    lines = text.splitlines()
    found = []
    for number, line in enumerate(lines):
        match = re.match(r'( *)(- +)?uses: *[\'"]?actions/upload-artifact@', line)
        if not match:
            continue
        column = len(match[1]) + len(match[2] or '')
        body = []
        for following in lines[number + 1:]:
            if following.strip() and indent(following) < column:
                break
            body.append(following)
        paths, level = [], None
        for at, entry in enumerate(body):
            key = re.match(r' *(path|compression-level):(.*)$', entry)
            if not key or indent(entry) <= column:
                continue
            value = scalar(key[2])
            if key[1] == 'compression-level':
                level = value
            elif re.fullmatch(r'[|>][-+0-9]*', value):
                for item in body[at + 1:]:
                    if item.strip() and indent(item) <= indent(entry):
                        break
                    if item.strip():
                        paths.append(item.strip())
            else:
                paths.append(value)
        found.append((number + 1, paths, level))
    return found


def compressed_only(workflow, paths):
    included = [path for path in paths if not path.startswith('!')]
    return bool(included) and all(
        COMPRESSED.search(path) or (workflow, path) in COMPRESSED_DIRS for path in included)


def violations(workflow, text):
    return [f'{workflow}:{line}: {", ".join(paths)}' for line, paths, level in uploads(text)
            if compressed_only(workflow, paths) and level != '0']


class ArtifactCompression(unittest.TestCase):
    def setUp(self):
        self.workflows = {path.name: path.read_text() for path in sorted(WORKFLOWS.iterdir())
                          if path.suffix in ('.yml', '.yaml')}

    def test_compressed_uploads_are_not_recompressed(self):
        found = [item for name, text in self.workflows.items() for item in violations(name, text)]
        self.assertEqual(found, [], 'set `compression-level: 0` on these uploads')

    def test_every_upload_step_is_read(self):
        for name, text in self.workflows.items():
            steps = uploads(text)
            with self.subTest(workflow=name):
                self.assertEqual(len(steps), len(re.findall(r'uses:.*actions/upload-artifact@', text)))
                for line, paths, _ in steps:
                    self.assertTrue(paths, f'{name}:{line}: no path read')

    def test_listed_directories_are_still_uploaded(self):
        uploaded = {(name, path) for name, text in self.workflows.items()
                    for _, paths, _ in uploads(text) for path in paths}
        self.assertEqual(set(COMPRESSED_DIRS) - uploaded, set(), 'stale COMPRESSED_DIRS entries')

    def check(self, with_block, expected):
        text = ('    steps:\n'
                '      - name: Upload\n'
                '        uses: actions/upload-artifact@v7.0.2\n'
                '        with:\n'
                '          name: sample\n'
                + ''.join(f'          {line}\n' for line in with_block)
                + '      - run: echo "compression-level: 0"\n')
        self.assertEqual(len(violations('sample.yml', text)), expected, with_block)

    def test_only_wholly_compressed_paths_need_the_setting(self):
        for block in (['path: out/disk.raw'], ['path: "out/*.tar.gz"  # evidence'],
                      ['path: |', '  a.zst', '  b.img', '  !b.zip'],
                      ['path: a.xz', 'compression-level: 6']):
            self.check(block, 1)
        for block in (['path: a.xz', 'compression-level: 0'], ['compression-level: 0', 'path: a.oci'],
                      ['path: |', '  a.zst', '  notes.txt'], ['path: overlay.tar'],
                      ['path: evidence/']):
            self.check(block, 0)


if __name__ == '__main__':
    unittest.main()
