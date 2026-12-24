#!/usr/bin/env python3
"""tuna-identity-live-proof's verdict on a test run, and its server's limits."""
import importlib.machinery
import importlib.util
import re
import subprocess
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts/tuna-identity-live-proof"
loader = importlib.machinery.SourceFileLoader("identity_live_proof", str(SCRIPT))
proof = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
loader.exec_module(proof)


def log(tests=proof.TESTS, passed=None, extra=""):
    passed = len(tests) if passed is None else passed
    return "".join(f"test {test} ... ok\n" for test in tests) + extra + (
        f"\ntest result: ok. {passed} passed; 0 failed; 0 ignored; 0 measured; 90 filtered out\n")


class Verdict(unittest.TestCase):
    def test_every_live_test_passing_is_a_proof(self):
        self.assertIsNone(proof.problem(0, log()))

    def test_a_skipped_test_is_not(self):
        # The tests pass without a homeserver, and say this.
        said = f"{proof.ENV} is not set: {proof.SKIPPED}\n"
        self.assertIn("skipped", proof.problem(0, log(extra=said)))

    def test_neither_is_a_missing_renamed_or_failed_one(self):
        self.assertIn("expected exactly", proof.problem(0, log(proof.TESTS[:1])))
        self.assertIn("expected exactly", proof.problem(0, ""))
        self.assertIn("did not run", proof.problem(0, log((proof.TESTS[0], "live_tests::live_other"))))
        self.assertIn("status 101", proof.problem(101, log()))
        self.assertIn("timeout", proof.problem("timeout", ""))

    def test_the_skip_message_and_tests_are_the_ones_in_the_source(self):
        source = (ROOT / "crates/identityd/src/live_tests.rs").read_text()
        self.assertIn(proof.SKIPPED, source)
        self.assertIn(f'"{proof.ENV}"', source)
        self.assertEqual(sorted(re.findall(r"#\[test\]\nfn (\w+)", source)),
                         sorted(test.removeprefix("live_tests::") for test in proof.TESTS))

    def test_the_test_binary_is_the_only_executable_built(self):
        library = '{"reason":"compiler-artifact","executable":null}\n'
        binary = '{"reason":"compiler-artifact","executable":"/t/identityd-1"}\n'
        self.assertEqual(proof.test_binary(library + binary), "/t/identityd-1")
        for messages in (library, binary * 2):
            with self.assertRaisesRegex(RuntimeError, "expected one"):
                proof.test_binary(messages)


class Server(unittest.TestCase):
    def test_it_only_listens_on_loopback_and_never_federates(self):
        config = proof.server_config(Path("/state"), 1234)
        self.assertEqual([(l["port"], l["bind_addresses"], l["resources"]) for l in config["listeners"]],
                         [(1234, ["127.0.0.1"], [{"names": ["client"]}])])
        self.assertEqual(config["federation_domain_whitelist"], [])
        self.assertEqual(config["trusted_key_servers"], [])
        self.assertIs(config["report_stats"], False)

    def test_a_server_that_exits_or_never_answers_fails(self):
        base = f"http://127.0.0.1:{proof.free_port()}"
        exited = subprocess.Popen([sys.executable, "-c", "raise SystemExit(3)"])
        exited.wait()
        with self.assertRaisesRegex(RuntimeError, "exited with status 3"):
            proof.wait_ready(exited, base)
        silent = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"])
        try:
            with self.assertRaisesRegex(RuntimeError, "did not answer"):
                proof.wait_ready(silent, base, seconds=0.5)
        finally:
            proof.stop(silent)

    def test_every_requirement_is_pinned_by_hash(self):
        text = proof.REQUIREMENTS.read_text().replace("\\\n", " ")
        lines = [line for line in text.splitlines() if line and not line.startswith("#")]
        self.assertTrue(any(line.startswith("matrix-synapse==") for line in lines))
        for line in lines:
            self.assertRegex(line, r"^[a-z0-9-]+==\S+ .*--hash=sha256:[0-9a-f]{64}")


if __name__ == "__main__":
    unittest.main()
