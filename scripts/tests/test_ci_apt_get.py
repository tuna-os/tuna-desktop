#!/usr/bin/env python3
"""scripts/ci-apt-get: a slow mirror is left, and dpkg is never interrupted."""
import json
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "ci-apt-get"
AZURE = "http://azure.archive.ubuntu.com/ubuntu"
ARCHIVE = "https://archive.ubuntu.com/ubuntu"

# Records each call with the mirror in use, and fails while a call is timed
# and the mirror is listed in SLOW (what `timeout` reports for a slow mirror).
FAKE = r'''#!/usr/bin/env python3
import json, os, subprocess, sys
name, args = os.path.basename(sys.argv[0]), sys.argv[1:]
if name == "sudo":
    os.execvp(args[0], args)
if name == "timeout":
    sys.exit(subprocess.run(args[2:], env=dict(os.environ, LIMIT=args[1])).returncode)
source = open(os.environ["CI_APT_ETC"] + "/sources.list").read().split()[1]
limit = os.environ.get("LIMIT")
words = [a for i, a in enumerate(args) if a != "-o" and args[i - 1] != "-o"]
with open(os.environ["CALLS"], "a") as log:
    log.write(json.dumps([source, limit, words]) + "\n")
if limit and source in os.environ.get("SLOW", "").split(",") and "update" not in words[:1] * (words[0] != os.environ["ACTION"]):
    sys.exit(124)
sys.exit(int(os.environ.get("INSTALL_STATUS", "0")) if words[0] == "install" and "--download-only" not in words else 0)
'''


class CiAptGet(unittest.TestCase):
    def run_script(self, *args, slow="", install_status="0"):
        with tempfile.TemporaryDirectory() as root:
            root = Path(root)
            (root / "bin").mkdir()
            for name in ("sudo", "timeout", "apt-get"):
                (root / "bin" / name).write_text(FAKE)
                (root / "bin" / name).chmod(0o755)
            (root / "sources.list").write_text(f"deb {AZURE} noble main\n")
            calls = root / "calls"
            calls.touch()
            env = dict(os.environ, PATH=f"{root / 'bin'}:{os.environ['PATH']}", CI_APT_ETC=str(root),
                       CALLS=str(calls), SLOW=slow, ACTION=args[0], INSTALL_STATUS=install_status)
            result = subprocess.run([SCRIPT, *args], env=env, capture_output=True, text=True, timeout=60)
            return result, [json.loads(line) for line in calls.read_text().splitlines()]

    def test_a_fast_mirror_is_kept(self):
        result, calls = self.run_script("install", "-y", "zstd")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(calls, [
            [AZURE, "40", ["install", "--download-only", "-y", "zstd"]],
            [AZURE, None, ["install", "-y", "zstd"]],
        ])

    def test_a_slow_mirror_is_left_for_the_other_archive(self):
        result, calls = self.run_script("install", "-y", "zstd", slow=AZURE)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(calls, [
            [AZURE, "40", ["install", "--download-only", "-y", "zstd"]],
            [ARCHIVE, "90", ["update", "-qq"]],
            [ARCHIVE, "150", ["install", "--download-only", "-y", "zstd"]],
            [ARCHIVE, None, ["install", "-y", "zstd"]],
        ])

    def test_two_slow_mirrors_end_in_a_try_without_a_limit(self):
        result, calls = self.run_script("install", "zstd", slow=f"{AZURE},{ARCHIVE}")
        self.assertEqual(result.returncode, 0, result.stderr)
        downloads = [(source, limit) for source, limit, words in calls if "--download-only" in words]
        self.assertEqual(downloads, [(AZURE, "40"), (ARCHIVE, "150"), (AZURE, "300"), (ARCHIVE, None)])

    def test_a_slow_update_moves_too(self):
        result, calls = self.run_script("update", "-qq", slow=AZURE)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(calls, [[AZURE, "40", ["update", "-qq"]], [ARCHIVE, "90", ["update", "-qq"]]])

    def test_a_failed_installation_fails_the_step(self):
        result, _ = self.run_script("install", "zstd", install_status="100")
        self.assertEqual(result.returncode, 100)


if __name__ == "__main__":
    unittest.main()
