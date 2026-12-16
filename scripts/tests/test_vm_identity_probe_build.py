"""The VM image's service-identity probe must compile under the strict
flags the image build uses (merge-group runs 49049142683, 49048460020).

tuna-vm-constraints-build compiles scripts/lib/tuna-service-identity-
probe.c with -std=c11 -Werror. Strict -std=c11 hides the POSIX
declarations in <stdlib.h>, so the probe's unsetenv("LD_PRELOAD") call
fails as an implicit declaration unless the compile defines a POSIX
feature-test macro. The image build then dies and every VM lane that
builds the Marlin image (marlin-vm, marlin-vm-autotz,
native-explicit-sync, native-colour) fails with it.

Only the compile and the build script's wording are checked here: no
guest, image build or Flatpak repository is needed.
"""
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
BUILD = ROOT / "packaging" / "marlin" / "vm-lane" / "tuna-vm-constraints-build"
PROBE = ROOT / "scripts" / "lib" / "tuna-service-identity-probe.c"

# The exact strict flags the image build compiles the probe with.
STRICT_FLAGS = ["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror",
                "-shared", "-fPIC"]


def probe_compile_line():
    """The cc command in the build script that compiles the probe."""
    text = BUILD.read_text()
    joined = re.sub(r"\\\n\s*", " ", text)
    for line in joined.splitlines():
        if "tuna-service-identity-probe.c" in line and line.strip().startswith("cc "):
            return line
    return None


class ProbeBuildFlags(unittest.TestCase):
    def test_build_script_declares_the_posix_feature_test_macro(self):
        line = probe_compile_line()
        self.assertIsNotNone(line,
                             "no cc line for the identity probe in tuna-vm-constraints-build")
        self.assertIn("-D_POSIX_C_SOURCE=200809L", line,
                      "the probe compile must define _POSIX_C_SOURCE so "
                      "strict -std=c11 declares unsetenv")

    def test_probe_compiles_under_the_script_flags(self):
        line = probe_compile_line()
        self.assertIsNotNone(line)
        flags = [token for token in line.split()
                 if token.startswith("-D") or token.startswith("-std=")]
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "tuna-vm-identity-probe.so"
            result = subprocess.run(
                ["cc", *STRICT_FLAGS, *flags, str(PROBE),
                 *subprocess.run(["pkg-config", "--cflags", "--libs", "gio-2.0"],
                                capture_output=True, text=True, check=True).stdout.split(),
                 "-o", str(out)],
                capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertTrue(out.exists())

    def test_probe_still_fails_without_the_macro(self):
        """Guards the test above: without the macro the strict compile
        must fail, so a future flags change cannot silently pass."""
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "tuna-vm-identity-probe.so"
            result = subprocess.run(
                ["cc", *STRICT_FLAGS, str(PROBE),
                 *subprocess.run(["pkg-config", "--cflags", "--libs", "gio-2.0"],
                                capture_output=True, text=True, check=True).stdout.split(),
                 "-o", str(out)],
                capture_output=True, text=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("unsetenv", result.stderr)


if __name__ == "__main__":
    unittest.main()
