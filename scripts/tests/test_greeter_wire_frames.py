#!/usr/bin/env python3
"""scripts/lib/tuna-wire-frames.py: the frame callbacks a WAYLAND_DEBUG=client
log never saw answered, which G-GREETER-TOOLTIP-CLOSE reports (#3241)."""

import pathlib
import subprocess
import sys
import tempfile
import unittest

SCRIPT = pathlib.Path(__file__).resolve().parents[1] / "lib" / "tuna-wire-frames.py"


def outstanding(log):
    with tempfile.NamedTemporaryFile("w", suffix=".log") as file:
        file.write(log)
        file.flush()
        return subprocess.run(
            [sys.executable, str(SCRIPT), file.name],
            check=True,
            capture_output=True,
            text=True,
        ).stdout.strip()


class WireFrames(unittest.TestCase):
    def test_answered_callbacks_leave_none(self):
        # libwayland 1.24 writes `#`, older ones `@`; ids are reused.
        log = (
            "[1.0]  -> wl_surface#44.frame(new id wl_callback#81)\n"
            "[2.0] {Default Queue} wl_callback#81.done(5)\n"
            "[3.0]  -> wl_surface@37.frame(new id wl_callback@65)\n"
            "[4.0] wl_callback@65.done(6)\n"
            "tuna-greeter: greeter page users\n"
        )
        self.assertEqual(outstanding(log), "none")

    def test_an_unanswered_callback_names_its_surface(self):
        log = (
            "[1.0]  -> wl_surface#44.frame(new id wl_callback#81)\n"
            "[2.0] wl_callback#81.done(5)\n"
            "[3.0]  -> wl_surface#44.frame(new id wl_callback#81)\n"
            "[4.0] {Default Queue}  -> wl_surface#53.frame(new id wl_callback#60)\n"
        )
        self.assertEqual(
            outstanding(log),
            "wl_surface#44:wl_callback#81 wl_surface#53:wl_callback#60",
        )


if __name__ == "__main__":
    unittest.main()
