#!/usr/bin/env python3
"""The lockdown identity probes displace the live portal backend (#1883).

`portal_probe` owns `org.freedesktop.impl.portal.desktop.gnome` with
REPLACE_EXISTING to present the backend's identity, which steals the name
from the live backend `portal_start` launched with `--replace`: the
backend loses its name and exits, and the probe exits without owning it.
The next portal request then D-Bus-activates a fresh backend without the
proof's Wayland environment, which starts settings-only
("Non-compatible display server") with no ScreenCast interface, so the
locked screencast picker can never appear and G-PORTAL-LOCKED times out.

`portal_restart` restores the pair after the probes, and the
save-to-disk gate calls it before the suspend and lock gates. These tests
pin both: the restart really kills the old processes, clears the
recorded PIDs and starts a fresh pair (with a stubbed start, against
real `sleep` processes), and the gate calls it after its last probe.
"""
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PROOF = ROOT / "scripts/tuna-gtk-shell-proof"
PART4 = ROOT / "scripts/lib/tuna-gtk-shell-proof-part-4.sh"


def extract_function(text, name):
    match = re.search(
        r"^" + re.escape(name) + r"\(\) \{$.*?^\}$", text, re.M | re.S
    )
    assert match is not None, f"{name}() not found"
    return match.group(0)


class PortalRestartTests(unittest.TestCase):
    def test_restart_kills_old_pair_and_starts_a_fresh_one(self):
        restart = extract_function(PROOF.read_text(), "portal_restart")
        with tempfile.TemporaryDirectory() as tmp:
            stub_log = Path(tmp) / "stub.log"
            harness = Path(tmp) / "harness.sh"
            harness.write_text(
                "#!/bin/sh\n"
                "STUB_LOG=\"$1\"\n"
                "fail() { echo \"fail $1 $2\" >&2; exit 1; }\n"
                # The stub start records its gate and launches a fresh pair.
                "portal_start() {\n"
                "  echo \"started ${1:-G-PORTAL-CONSENT}\" >>\"$STUB_LOG\"\n"
                "  sleep 60 & NEW1=$!\n"
                "  sleep 60 & NEW2=$!\n"
                "  PORTAL_PIDS=\"$NEW1 $NEW2\"\n"
                "}\n"
                + restart
                + "\n"
                "sleep 60 & OLD1=$!\n"
                "sleep 60 & OLD2=$!\n"
                "PORTAL_PIDS=\"$OLD1 $OLD2\"\n"
                "portal_restart G-LOCKDOWN-SAVE-TO-DISK\n"
                "kill -0 \"$OLD1\" && echo OLD1-ALIVE || echo OLD1-DEAD\n"
                "kill -0 \"$OLD2\" && echo OLD2-ALIVE || echo OLD2-DEAD\n"
                "echo \"pids=$PORTAL_PIDS\"\n"
                "for pid in $PORTAL_PIDS; do kill -0 \"$pid\" && echo \"NEW-ALIVE $pid\" || echo \"NEW-DEAD $pid\"; done\n"
                # Retire the fresh pair the stub start launched.
                "for pid in $PORTAL_PIDS; do kill \"$pid\" 2>/dev/null || true; done\n"
            )
            result = subprocess.run(
                ["sh", str(harness), str(stub_log)],
                capture_output=True, text=True, timeout=30,
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertIn("OLD1-DEAD", result.stdout)
            self.assertIn("OLD2-DEAD", result.stdout)
            self.assertEqual(stub_log.read_text().strip(),
                             "started G-LOCKDOWN-SAVE-TO-DISK")
            pids = re.search(r"^pids=(.+)$", result.stdout, re.M).group(1).split()
            self.assertEqual(len(pids), 2)
            self.assertTrue(all(line.startswith("NEW-ALIVE")
                                for line in result.stdout.splitlines()
                                if line.startswith("NEW-")),
                            result.stdout)

    def test_restart_is_a_noop_without_a_live_pair(self):
        restart = extract_function(PROOF.read_text(), "portal_restart")
        with tempfile.TemporaryDirectory() as tmp:
            stub_log = Path(tmp) / "stub.log"
            harness = Path(tmp) / "harness.sh"
            harness.write_text(
                "#!/bin/sh\n"
                "STUB_LOG=\"$1\"\n"
                "fail() { echo \"fail $1 $2\" >&2; exit 1; }\n"
                "portal_start() { echo started >>\"$STUB_LOG\"; }\n"
                + restart
                + "\n"
                "PORTAL_PIDS=\"\"\n"
                "portal_restart G-LOCKDOWN-SAVE-TO-DISK\n"
                "echo \"rc=$? pids=$PORTAL_PIDS\"\n"
            )
            result = subprocess.run(
                ["sh", str(harness), str(stub_log)],
                capture_output=True, text=True, timeout=30,
            )
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertIn("rc=0 pids=", result.stdout)
            self.assertFalse(stub_log.exists())

    def test_save_to_disk_gate_restarts_the_portal_after_its_probes(self):
        lines = PART4.read_text().splitlines()
        pass_idx = next(
            i for i, line in enumerate(lines)
            if line.startswith("pass G-LOCKDOWN-SAVE-TO-DISK")
        )
        probe_idx = max(
            i for i, line in enumerate(lines[:pass_idx])
            if "portal_probe lockdown-portal" in line
        )
        restart_idx = next(
            i for i, line in enumerate(lines)
            if line.strip() == "portal_restart G-LOCKDOWN-SAVE-TO-DISK"
        )
        self.assertLess(probe_idx, restart_idx)
        self.assertLess(restart_idx, pass_idx)

    def test_start_launches_the_backend_on_wayland_with_replace(self):
        start = extract_function(PROOF.read_text(), "portal_start")
        self.assertIn('WAYLAND_DISPLAY="$SOCKET_NAME" GDK_BACKEND=wayland', start)
        self.assertIn('"$PORTAL_BACKEND" --replace', start)
        # A second start is a no-op while the pair is live.
        self.assertIn('[ -z "$PORTAL_PIDS" ] || return 0', start)
        restart = extract_function(PROOF.read_text(), "portal_restart")
        self.assertIn('PORTAL_PIDS=""', restart)
        self.assertIn("portal_start", restart)


if __name__ == "__main__":
    unittest.main()
