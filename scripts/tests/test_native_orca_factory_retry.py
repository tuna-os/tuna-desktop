#!/usr/bin/env python3
"""The native Orca factory step retries a transient APT mirror failure.

The factory's Ubuntu container runs `apt-get update` without a retry, so an
archive mirror caught mid-sync fails the cell with "File has unexpected size"
(run 48338686200) or with 404s for packages its index still names (run
48305161727). Main hits this too. The step retries the cell from a clean
output directory; this executes that exact retry body with a stubbed factory,
so no network, Docker or package build is involved.
"""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import yaml

ROOT = Path(__file__).resolve().parents[2]
WORKFLOW = ROOT / ".github/workflows/ci.yml"


class NativeOrcaFactoryRetry(unittest.TestCase):
    def setUp(self):
        steps = yaml.safe_load(WORKFLOW.read_text())["jobs"]["orca-speech"]["steps"]
        step = next(s for s in steps if s.get("name") == "Build and install pinned native Orca")
        body = step["run"]
        self.assertIn("for attempt in 1 2 3; do", body,
                      "the native Orca factory must retry a transient APT mirror failure")
        start = body.index("factory_log=")
        end = body.index('test "$built" = 1')
        self.retry = body[start:end] + 'test "$built" = 1\n'
        self.temporary = tempfile.TemporaryDirectory()
        self.root = Path(self.temporary.name)
        self.factory = self.root / "orca-factory"
        self.artifacts = self.root / "orca-speech-artifacts"
        (self.factory / "source/scripts").mkdir(parents=True)
        self.artifacts.mkdir()
        bin_dir = self.root / "bin"
        bin_dir.mkdir()
        # The real step uses sudo to remove root-owned container output;
        # the test's temporary tree is owned by the runner.
        sudo = bin_dir / "sudo"
        sudo.write_text('#!/bin/sh\nexec "$@"\n')
        sudo.chmod(0o755)
        self.env = {
            **os.environ,
            "PATH": str(bin_dir) + os.pathsep + os.environ["PATH"],
            "factory": str(self.factory),
            "artifacts": str(self.artifacts),
            "source_date_epoch": "1700000000",
        }
        (self.factory / "source/scripts/run-package-factory-cell.sh").write_text("""#!/usr/bin/env bash
set -euo pipefail
count=0
[ ! -f "$factory/attempts" ] || count=$(cat "$factory/attempts")
count=$((count + 1))
printf '%s\\n' "$count" > "$factory/attempts"
printf 'attempt=%s output_preexists=%s\\n' "$count" \\
  "$([ -e "$OUT_DIR" ] && echo yes || echo no)" >> "$factory/attempt-state"
mkdir -p "$OUT_DIR/artifacts"
echo partial > "$OUT_DIR/artifacts/partial-from-$count"
if [ "$count" -le "${FAIL_ATTEMPTS:-0}" ]; then
  echo 'E: Failed to fetch http://archive.ubuntu.com/... File has unexpected size' >&2
  exit 100
fi
echo deb > "$OUT_DIR/artifacts/orca_50.3-0ubuntu0.1+tuna1_all.deb"
""")

    def tearDown(self):
        self.temporary.cleanup()

    def run_factory(self, failures):
        return subprocess.run(
            ["bash", "--noprofile", "--norc", "-eo", "pipefail", "-c", self.retry],
            cwd=self.factory / "source",
            env={**self.env, "FAIL_ATTEMPTS": str(failures)},
            text=True, capture_output=True, timeout=30)

    def test_a_transient_mirror_failure_is_retried_to_success(self):
        result = self.run_factory(failures=2)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual((self.factory / "attempts").read_text().strip(), "3")
        states = (self.factory / "attempt-state").read_text().splitlines()
        # Every attempt starts from a clean output directory, not the
        # previous attempt's partial tree.
        self.assertEqual(states, [
            "attempt=1 output_preexists=no",
            "attempt=2 output_preexists=no",
            "attempt=3 output_preexists=no",
        ])
        self.assertTrue((self.factory / "output/artifacts/orca_50.3-0ubuntu0.1+tuna1_all.deb").is_file())
        log = (self.artifacts / "native-orca-factory.log").read_text()
        self.assertIn("=== native Orca factory attempt 1 ===", log)
        self.assertIn("=== native Orca factory attempt 2 ===", log)
        self.assertIn("=== native Orca factory attempt 3 ===", log)
        self.assertIn("File has unexpected size", log)
        self.assertIn("native Orca factory attempt 1 failed", result.stderr)
        self.assertIn("native Orca factory attempt 2 failed", result.stderr)
        self.assertNotIn("attempt 3 failed", result.stderr)

    def test_persistent_failure_stops_after_the_bounded_attempts(self):
        result = self.run_factory(failures=3)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual((self.factory / "attempts").read_text().strip(), "3")
        self.assertIn("native Orca factory attempt 3 failed", result.stderr)
        self.assertFalse((self.factory / "output/artifacts/orca_50.3-0ubuntu0.1+tuna1_all.deb").exists())


if __name__ == "__main__":
    unittest.main()
