#!/usr/bin/env python3
"""A gate a proof names needs its manifest line in the same pull request: only
a full run would otherwise notice (#3368). Only the check-scripts job runs
this file, so editing the exemption list selects no proof lane."""
import fnmatch
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts/lib/tuna-proof-shards.py"
MANIFEST = ROOT / "scripts/lib/tuna-proof-shards.manifest"
ELSEWHERE = ROOT / "scripts/lib/tuna-proof-gates-elsewhere.txt"
# The jobs whose evidence the two aggregators check.
JOBS = ("gtk-shell-shard", "gtk-shell", "journey-package", "journey-shard", "journey")


def run(*args):
    return subprocess.run([sys.executable, str(SCRIPT), "names", *map(str, args)],
                          capture_output=True, text=True, timeout=60)


def write(root, files):
    for rel, text in files.items():
        path = root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)


def code(text):
    return "\n".join(line for line in text.splitlines() if not line.lstrip().startswith("#"))


def job(workflow, name):
    return re.search(rf"^  {name}:\n(.*?)(?=^  [\w-]+:\n|\Z)", workflow, re.M | re.S)[1]


class GateNames(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        write(self.root, {
            "scripts/tuna-x-proof": 'pass G-OLD "old"\n',
            "manifest": "gtk-shell\tx/assertions.txt\tG-OLD\n",
            "elsewhere": "# comment\nscripts/tuna-drm\nscripts/lib/vm_*\nG-ONLY-FAILS\n",
            "scripts/tuna-drm": "pass D-ELSEWHERE ok\n",
            "scripts/lib/vm_x.py": 'GATE = "V-ELSEWHERE"\n',
        })

    def names(self):
        return run("--manifest", self.root / "manifest",
                   "--elsewhere", self.root / "elsewhere", "--root", self.root)

    def assert_unlisted(self, gate, where, line):
        checked = self.names()
        self.assertEqual(checked.returncode, 1, line)
        self.assertIn(f"UNLISTED  {gate} (in {where})", checked.stdout, line)

    def test_listed_and_excepted_gates_pass(self):
        write(self.root, {"scripts/lib/y.sh": '# G-COMMENT\n  // G-COMMENT\nfail G-ONLY-FAILS "no"\n'
                                             'fail "$gate" x\npass G-OLD-$n x\ngate=G-OLD-${mode^^}\n',
                          "scripts/tests/test_y.py": '"G-FIXTURE pass"\n'})
        checked = self.names()
        self.assertEqual(checked.returncode, 0, checked.stdout + checked.stderr)

    def test_a_new_gate_fails_in_every_form_the_proofs_use(self):
        for gate, line in (
                ("G-NEW", 'pass G-NEW "new"'), ("G-NEW", 'fail G-NEW "broke"'),
                ("G-NEW", 'lines.append("G-NEW pass ok")'), ("G-NEW", "assert_state G-NEW .locked"),
                ("G-NEW", "kr_gate=G-NEW"), ("G-NEW", "local gate=G-NEW"),
                ("G-NEW", 'gate = "G-NEW"'), ("G-NEW", 'gate("G-NEW", ok, "d")'),
                ("MP-NEW", 'label = {"instant": "MP-NEW"}'),
                # A whole assertions file written as one string.
                ("WL-NEW", r'write("WL-OLD pass a\nWL-NEW pass b\n")'),
                ("XY-NEW", r'write("G-OLD pass a\nXY-NEW pass b\n")'),
                # A marker without a hyphen.
                ("NEWBARS", "('newbars', 'TUNA_X=1', 'test', 'NEWBARS pass ', 'scope'),")):
            write(self.root, {"scripts/tuna-x-proof": f'pass G-OLD "old"\n    {line}\n'})
            self.assert_unlisted(gate, "scripts/tuna-x-proof", line)

    def test_the_line_to_add_is_printed(self):
        write(self.root, {"scripts/tuna-x-proof": 'pass G-OLD "old"\npass G-NEW "new"\n'})
        self.assertIn("gtk-shell\tx/assertions.txt\tG-NEW", self.names().stdout)

    def test_a_new_script_is_checked(self):
        write(self.root, {"scripts/tuna-new-proof": "pass G-NEW ok\n"})
        self.assertIn("<ARTIFACT>\t<FILE>\tG-NEW", self.names().stdout)

    def test_gates_the_proof_jobs_write_are_checked(self):
        step = "      - run: printf '%s\\n' 'G-NEW pass ok' >>out/assertions.txt\n"
        for name in JOBS:
            write(self.root, {".github/workflows/ci.yml": f"jobs:\n  {name}:\n{step}"})
            self.assert_unlisted("G-NEW", ".github/workflows/ci.yml", name)
        # Other jobs' artifacts never reach the aggregators.
        write(self.root, {".github/workflows/ci.yml": f"jobs:\n  drm-smoke:\n{step}"})
        self.assertEqual(self.names().returncode, 0)


class CheckedInTree(unittest.TestCase):
    def setUp(self):
        self.entries = [line.strip() for line in ELSEWHERE.read_text().splitlines()
                        if line.strip() and not line.startswith("#")]
        self.workflow = (ROOT / ".github/workflows/ci.yml").read_text()

    def test_it_is_in_step(self):
        checked = run("--manifest", MANIFEST, "--elsewhere", ELSEWHERE, "--root", ROOT)
        self.assertEqual(checked.returncode, 0, checked.stdout + checked.stderr)

    def test_no_excepted_script_is_run_by_a_proof_job(self):
        """An exemption for a script these jobs run would hide its gates."""
        ran = "\n".join(code(job(self.workflow, name)) for name in JOBS)
        ran += "".join(code(path.read_text()) for pattern in
                       ("tuna-gtk-shell-proof", "lib/tuna-gtk-shell-proof-part-*.sh")
                       for path in (ROOT / "scripts").glob(pattern))
        scripts = [path.relative_to(ROOT).as_posix() for path in (ROOT / "scripts").rglob("*")
                   if path.is_file()]
        run_and_excepted = [
            script for script in scripts
            if any("/" in entry and fnmatch.fnmatch(script, entry) for entry in self.entries)
            and re.search(rf"(?<![\w-]){re.escape(Path(script).name)}(?![\w.-])", ran)]
        # tuna-lock-auth-proof names its cases by letter; the next test covers it.
        self.assertEqual(run_and_excepted, ["scripts/tuna-lock-auth-proof"])

    def test_the_lock_authentication_proofs_gates_are_the_manifests(self):
        """A case added to tuna-lock-auth-proof without its manifest line
        would only fail in the aggregator, after every shard ran."""
        proof = (ROOT / "scripts/tuna-lock-auth-proof").read_text()
        gates = dict(re.findall(r"^ +([A-Z])-\*\) echo (G-[A-Z-]+) ;;$", proof, re.M))
        cases = set(re.findall(r"^ *pass ([A-Z])-", proof, re.M))
        self.assertEqual(cases, set(gates))
        entries = [line.split("\t") for line in MANIFEST.read_text().splitlines()]
        self.assertEqual(sorted(gates.values()),
                         [entry[2] for entry in entries
                          if entry[:2] == ["gtk-shell", "lock-auth/assertions.txt"]])

    def test_the_pull_request_check_runs_these_tests(self):
        self.assertIn("python3 scripts/lib/tuna-proof-gate-names-tests.py",
                      job(self.workflow, "check-scripts"))


if __name__ == "__main__":
    unittest.main()
