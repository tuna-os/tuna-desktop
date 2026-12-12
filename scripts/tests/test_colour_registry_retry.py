#!/usr/bin/env python3
"""The native GNOME colour fixture retries transient registry failures only.

No registry or podman is invoked: the helper sees synthetic completed
processes and exceptions, and the checks run in the always-on `check` job.
"""
import importlib.machinery
import importlib.util
from pathlib import Path
import subprocess
import unittest

ROOT = Path(__file__).resolve().parents[2]
LOADER = importlib.machinery.SourceFileLoader(
    "colour_reference", str(ROOT / "scripts/tuna-color-gnome-reference-ci"))
SPEC = importlib.util.spec_from_loader(LOADER.name, LOADER)
COLOUR = importlib.util.module_from_spec(SPEC)
LOADER.exec_module(COLOUR)


def completed(code):
    return subprocess.CompletedProcess(["registry-tool"], code)


class RegistryRetry(unittest.TestCase):
    def test_a_transient_failure_retries_and_then_succeeds(self):
        results = [completed(1), completed(1), completed(0)]
        attempts = []
        delays = []

        def operation():
            attempts.append(1)
            return results[len(attempts) - 1]

        result = COLOUR.retry_call(operation, delay=7, sleep=delays.append)
        self.assertEqual(result.returncode, 0)
        self.assertEqual((len(attempts), delays), (3, [7, 7]))

    def test_success_does_not_retry(self):
        delays = []
        result = COLOUR.retry_call(lambda: completed(0), sleep=delays.append)
        self.assertEqual(result.returncode, 0)
        self.assertEqual(delays, [])

    def test_failure_is_bounded_and_raises(self):
        attempts = []
        delays = []

        def operation():
            attempts.append(1)
            return completed(1)

        with self.assertRaisesRegex(RuntimeError, r"registry-tool failed \(1\)"):
            COLOUR.retry_call(operation, attempts=3, delay=2, sleep=delays.append)
        self.assertEqual((len(attempts), delays), (3, [2, 2]))

    def test_operation_exception_is_retried_then_reraised(self):
        attempts = []

        def operation():
            attempts.append(1)
            raise RuntimeError("tls: certificate required")

        with self.assertRaisesRegex(RuntimeError, "certificate required"):
            COLOUR.retry_call(operation, attempts=3, delay=0, sleep=lambda _: None)
        self.assertEqual(len(attempts), 3)

    def test_unchecked_returns_the_last_failed_process(self):
        result = COLOUR.retry_call(lambda: completed(9), check=False, attempts=2,
                                   delay=0, sleep=lambda _: None)
        self.assertEqual(result.returncode, 9)


if __name__ == "__main__":
    unittest.main()