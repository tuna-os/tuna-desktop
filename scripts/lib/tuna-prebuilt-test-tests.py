#!/usr/bin/env python3
"""scripts/tuna-prebuilt-test runs an already built integration test and must
never pass when that test is missing, ignored or not run."""
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "tuna-prebuilt-test"
OK = "test result: ok. {passed} passed; 0 failed; {ignored} ignored; 0 measured; 0 filtered out; finished in 0.00s"


class PrebuiltTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.package = self.root / "crates" / "osk"
        self.package.mkdir(parents=True)

    def binary(self, passed=1, ignored=0, status=0, name="fake"):
        path = self.root / name
        path.write_text(
            f"#!{sys.executable}\n"
            "import os, sys\n"
            "print('cwd', os.getcwd())\n"
            "print('manifest', os.environ['CARGO_MANIFEST_DIR'])\n"
            "print('args', *sys.argv[1:])\n"
            f"print({OK.format(passed=passed, ignored=ignored)!r})\n"
            f"sys.exit({status})\n")
        path.chmod(0o755)
        return str(path)

    def artifact(self, executable, package_id=None, target="icons", kind="test"):
        return {"reason": "compiler-artifact",
                "package_id": package_id or f"path+file://{self.package}#tuna-osk@0.1.0",
                "manifest_path": str(self.package / "Cargo.toml"),
                "target": {"name": target, "kind": [kind]},
                "executable": executable}

    def run_script(self, artifacts, *args, package="tuna-osk", target="icons"):
        build = self.root / "build.json"
        build.write_text("".join(json.dumps(a) + "\n" for a in artifacts))
        return subprocess.run(
            [sys.executable, str(SCRIPT), str(build), package, target, "--", *args],
            capture_output=True, text=True, timeout=60)

    def assert_fails(self, result, message):
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn(message, result.stderr)

    def test_success_runs_in_the_package_directory_with_the_arguments(self):
        result = self.run_script([self.artifact(self.binary())], "--exact", "a_test", "--nocapture")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"cwd {self.package.resolve()}", result.stdout)
        self.assertIn(f"manifest {self.package}", result.stdout)
        self.assertIn("args --exact a_test --nocapture", result.stdout)

    def test_a_package_id_without_a_name_is_named_by_its_directory(self):
        artifact = self.artifact(self.binary(), package_id=f"path+file://{self.root}/crates/tuna-osk#0.1.0")
        self.assertEqual(self.run_script([artifact]).returncode, 0)

    def test_a_missing_target_fails(self):
        binary = self.binary()
        for artifacts in ([], [self.artifact(binary, target="other")],
                          [self.artifact(binary, kind="bin")],
                          [self.artifact(binary, package_id="path+file:///x#other@1.0.0")],
                          [self.artifact(None)]):
            self.assert_fails(self.run_script(artifacts), "found 0")

    def test_a_binarys_unit_tests_are_named_with_a_bin_prefix(self):
        program = self.artifact(str(self.root / "gone"), target="greeter", kind="bin")
        program["profile"] = {"test": False}
        tests = self.artifact(self.binary(), target="greeter", kind="bin")
        tests["profile"] = {"test": True}
        result = self.run_script([program, tests], target="bin:greeter")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assert_fails(self.run_script([program], target="bin:greeter"), "found 0")

    def test_an_ambiguous_target_fails(self):
        artifacts = [self.artifact(self.binary()), self.artifact(self.binary(name="second"))]
        self.assert_fails(self.run_script(artifacts), "found 2")

    def test_a_missing_executable_fails(self):
        self.assert_fails(self.run_script([self.artifact(str(self.root / "gone"))]), "gone")

    def test_zero_tests_run_fails(self):
        self.assert_fails(self.run_script([self.artifact(self.binary(passed=0))]), "no test passed")

    def test_fewer_passes_than_exact_names_fails(self):
        result = self.run_script([self.artifact(self.binary(passed=1))], "--exact", "a", "b")
        self.assert_fails(result, "expected 2")

    def test_an_ignored_test_fails(self):
        self.assert_fails(self.run_script([self.artifact(self.binary(ignored=1))]), "ignored")

    def test_a_failing_binary_fails(self):
        self.assert_fails(self.run_script([self.artifact(self.binary(status=3))]), "status 3")

    def test_output_without_a_result_line_fails(self):
        path = self.root / "silent"
        path.write_text("#!/bin/sh\nexit 0\n")
        path.chmod(0o755)
        self.assert_fails(self.run_script([self.artifact(str(path))]), "no test result")


if __name__ == "__main__":
    unittest.main()
