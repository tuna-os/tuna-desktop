#!/usr/bin/env python3
"""tuna-redraws counts each DRM client's GPU time once."""

import subprocess
import sys
import tempfile
import unittest
from importlib.machinery import SourceFileLoader
from importlib.util import module_from_spec, spec_from_loader
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "tuna-redraws"
loader = SourceFileLoader("tuna_redraws", str(SCRIPT))
redraws = module_from_spec(spec_from_loader(loader.name, loader))
loader.exec_module(redraws)


def fdinfo(client, ns):
    return f"drm-client-id:\t{client}\ndrm-pdev:\t0000:00:02.0\ndrm-engine-render:\t{ns} ns\ndrm-engine-capacity-video:\t2\n"


class Redraws(unittest.TestCase):
    def test_fdinfo(self):
        self.assertEqual(redraws.parse_fdinfo(fdinfo(7, 500)), (("0000:00:02.0", "7"), 500))
        self.assertIsNone(redraws.parse_fdinfo("pos:\t0\nflags:\t02\n"))

    def test_shared_client_counts_once(self):
        with tempfile.TemporaryDirectory() as directory:
            proc = Path(directory)
            for pid, fd in ((10, 3), (10, 4), (11, 3)):
                (proc / str(pid) / "fdinfo").mkdir(parents=True, exist_ok=True)
                (proc / str(pid) / "fdinfo" / str(fd)).write_text(fdinfo(7, 500))
            self.assertEqual(redraws.snapshot(proc), {("0000:00:02.0", "7"): (10, 500)})

    def test_usage(self):
        before = {"a": (10, 0), "b": (11, 0)}
        after = {"a": (10, 100_000_000), "b": (11, 500_000_000), "new": (12, 9)}
        self.assertEqual(redraws.usage(before, after, 1), [(50.0, 11), (10.0, 10)])

    def test_bad_length_is_refused(self):
        result = subprocess.run([sys.executable, str(SCRIPT), "--seconds", "0"], capture_output=True)
        self.assertEqual(result.returncode, 2)


if __name__ == "__main__":
    unittest.main()
