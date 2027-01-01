"""The registry gate must reject a stale or mislabelled GNOME baseline."""
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts/tuna-wayland-info-compare"
FIXTURES = ROOT / "tests/protocols"


def compare(candidate, *args):
    return subprocess.run(
        [sys.executable, SCRIPT, candidate, *args], capture_output=True, text=True,
        check=False, timeout=5,
    )


def global_line(name, version, registry_id=1):
    return f"interface: '{name}', version: {version}, name: {registry_id}\n"


class WaylandInfoCompareTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.capture = self.root / "gnome.txt"
        self.candidate = self.root / "tuna.txt"
        self.tsv = self.root / "ref.tsv"
        self.report = self.root / "report.txt"
        self.compositor = global_line("wl_compositor", 6)
        self.capture.write_text(self.compositor, encoding="utf-8")
        self.candidate.write_text(self.compositor, encoding="utf-8")

    def compare_fixture(self, extra_rows=""):
        self.tsv.write_text(f"wl_compositor\t6\tcapture\tmatch\n{extra_rows}", encoding="utf-8")
        return compare(self.candidate, "--reference", self.tsv, "--reference-capture",
                       self.capture, "--report", self.report)

    def test_both_retained_reference_pairs_match_their_raw_captures(self):
        headless = FIXTURES / "gnome51-wayland-info.txt"
        marlin = FIXTURES / "marlin-gnome-wayland-info.txt"
        for capture, args, count in (
            (headless, (), 40),
            (marlin, ("--reference", FIXTURES / "marlin-gnome51-globals.tsv",
                      "--reference-capture", marlin), 41),
        ):
            with self.subTest(capture=capture.name):
                result = compare(capture, *args)
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertIn(f"{count} captured globals verified", result.stdout)

    def test_version_drift_fails_even_when_candidate_meets_the_tsv_floor(self):
        self.capture.write_text(global_line("wl_compositor", 7), encoding="utf-8")
        result = self.compare_fixture()
        self.assertEqual(result.returncode, 1)
        self.assertIn("wl_compositor: GNOME capture has v7, reference lists v6", result.stdout)
        self.assertEqual(self.report.read_text(encoding="utf-8"), result.stdout)

    def test_an_unobserved_global_cannot_be_labelled_captured(self):
        result = self.compare_fixture("wp_drm_lease_device_v1\t1\tcapture\tcond:native-kms\n")
        self.assertEqual(result.returncode, 1)
        self.assertIn("wp_drm_lease_device_v1: listed as captured at v1, absent", result.stdout)

    def test_an_observed_global_must_have_a_captured_row(self):
        self.capture.write_text(self.compositor + global_line("wl_output", 4, 2), encoding="utf-8")
        for rows in ("", "wl_output\t4\tsource\tgap:fixture\n"):
            with self.subTest(rows=rows):
                result = self.compare_fixture(rows)
                self.assertEqual(result.returncode, 1)
                self.assertIn("wl_output: GNOME capture has v4, no captured reference row", result.stdout)

    def test_duplicate_reference_rows_cannot_override_each_other(self):
        result = self.compare_fixture("wl_compositor\t5\tcapture\tmatch\n")
        self.assertEqual(result.returncode, 1)
        self.assertIn("duplicate interface wl_compositor", result.stderr)

    def test_empty_capture_fails_with_a_reference_error(self):
        self.capture.write_text("", encoding="utf-8")
        result = self.compare_fixture()
        self.assertEqual(result.returncode, 1)
        self.assertIn("no GNOME registry globals", result.stdout)

    def test_valid_baseline_still_rejects_candidate_below_floor(self):
        self.candidate.write_text(global_line("wl_compositor", 5), encoding="utf-8")
        result = self.compare_fixture()
        self.assertEqual(result.returncode, 1)
        self.assertIn("FAIL wl_compositor: v5, need v6", result.stdout)


if __name__ == "__main__":
    unittest.main()
