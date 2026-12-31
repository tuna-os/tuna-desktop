#!/usr/bin/env python3
"""Unit tests of scripts/lib/drm_hw_cursor.py, the flag-on (TUNA_HW_CURSOR=1)
pass of the DRM pointer proofs (#1931, ADR 0015 slice (d)(ii)): the check
that keeps such a pass from passing vacuously, the cursor planes its vkms
devices need, and the D-CURSOR-PLANE-LANES gate made of all the passes.
"""
import argparse
import contextlib
import importlib.machinery
import importlib.util
import io
import json
import os
from pathlib import Path
import re
import runpy
import socket
import subprocess
import sys
import tempfile
import types
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
HELPER = ROOT / "scripts/lib/drm_hw_cursor.py"
sys.path.insert(0, str(ROOT / "scripts/lib"))
import drm_dual as dual  # noqa: E402
import drm_hw_cursor as hw  # noqa: E402

THREADS = ["tuna-compositor", "tuna-input"]
# The refusal line of crates/compositor/src/drm/cursor_plane.rs.
REFUSAL = ("tuna-compositor: drm: Virtual-2: cursor plane show: Invalid argument (os error 22); "
           "drawing the cursor")


def planes(*rows):
    return {"cursor_planes": [
        {"connector": name, "in_use": used, "position": [3, 4] if used else None,
         "fallback": None if used else "off-output"} for name, used in rows]}


class FlagTest(unittest.TestCase):
    def test_only_exactly_one_turns_the_flag_on(self):
        self.assertTrue(hw.flag_on({"TUNA_HW_CURSOR": "1"}))
        for env in ({}, {"TUNA_HW_CURSOR": "0"}, {"TUNA_HW_CURSOR": "true"}, {"TUNA_HW_CURSOR": ""}):
            self.assertFalse(hw.flag_on(env), env)


class CheckTest(unittest.TestCase):
    def test_a_thread_and_a_plane_in_use_pass(self):
        self.assertEqual(hw.problems(THREADS, planes(("Virtual-1", True), ("Virtual-2", False))), [])

    def test_no_input_thread_fails(self):
        self.assertIn("tuna-input", hw.problems(["tuna-compositor"], planes(("Virtual-1", True)))[0])

    def test_a_state_without_cursor_planes_fails(self):
        self.assertIn("no cursor_planes", hw.problems(THREADS, {})[0])

    def test_a_composited_cursor_fails(self):
        self.assertIn("no cursor plane is in use", hw.problems(THREADS, planes(("Virtual-1", False)))[0])

    def test_the_named_output_needs_its_own_plane_in_use(self):
        state = planes(("Virtual-1", True), ("Virtual-2", False))
        self.assertEqual(hw.problems(THREADS, state, connector="Virtual-1"), [])
        self.assertIn("Virtual-2", hw.problems(THREADS, state, connector="Virtual-2")[0])

    def test_without_requiring_use_the_planes_must_still_be_reported(self):
        self.assertEqual(hw.problems(THREADS, planes(("Virtual-1", False)), in_use=False), [])
        self.assertTrue(hw.problems(THREADS, {}, in_use=False))

    def test_a_refused_plane_call_is_found_in_the_log(self):
        self.assertEqual(hw.refusals(f"x\n{REFUSAL}\ny\n"), [REFUSAL])
        self.assertEqual(hw.refusals("tuna-compositor: drm: output Virtual-1\n"), [])

    def test_a_refused_plane_in_the_state_fails_without_requiring_use(self):
        state = planes(("Virtual-1", False))
        state["cursor_planes"][0]["fallback"] = "refused"
        found = hw.problems(THREADS, state, in_use=False)
        self.assertTrue(found and "refused" in found[0], found)

    def test_the_refusals_command_fails_on_a_refused_or_missing_log(self):
        with tempfile.TemporaryDirectory() as directory:
            log = Path(directory, "compositor.log")
            def run():
                return subprocess.run([sys.executable, str(HELPER), "refusals", str(log)],
                                      capture_output=True, text=True)
            self.assertEqual(run().returncode, 1, "a log that was never written")
            log.write_text("tuna-compositor: drm: output Virtual-1\n")
            self.assertEqual(run().returncode, 0)
            log.write_text(f"x\n{REFUSAL}\n")
            refused = run()
            self.assertEqual(refused.returncode, 1)
            self.assertIn(REFUSAL, refused.stderr)

    def test_thread_names_reads_each_task(self):
        with tempfile.TemporaryDirectory() as proc:
            for tid, name in (("7", "tuna-compositor"), ("8", "tuna-input")):
                task = Path(proc, "7/task", tid)
                task.mkdir(parents=True)
                (task / "comm").write_text(name + "\n")
            self.assertEqual(sorted(hw.thread_names(7, proc)), THREADS)


def fake_process(proc, pid, ppid, argv, threads=()):
    """A /proc entry: what `live_problems` and `descendant` read."""
    base = Path(proc, str(pid))
    base.mkdir(parents=True)
    (base / "stat").write_text(f"{pid} (a b) c) S {ppid} 1 1\n")
    (base / "cmdline").write_bytes(b"".join(arg.encode() + b"\0" for arg in argv))
    for tid, name in enumerate(threads):
        task = base / "task" / str(tid)
        task.mkdir(parents=True)
        (task / "comm").write_text(name + "\n")


class LiveTest(unittest.TestCase):
    """The check of the proofs that need no state file and no plane in use."""

    def live(self, threads, log):
        with tempfile.TemporaryDirectory() as proc:
            fake_process(proc, 7, 1, ["tuna-compositor"], threads)
            path = Path(proc, "compositor.log")
            if log is not None:
                path.write_text(log)
            return hw.live_problems(7, path, proc)

    def test_a_thread_and_a_log_without_refusals_pass(self):
        self.assertEqual(self.live(THREADS, "tuna-compositor: drm: output Virtual-1\n"), [])

    def test_no_input_thread_fails(self):
        self.assertIn("tuna-input", self.live(["tuna-compositor"], "")[0])

    def test_a_refused_or_missing_log_fails(self):
        self.assertIn(REFUSAL, self.live(THREADS, f"{REFUSAL}\n")[0])
        self.assertIn("compositor.log", self.live(THREADS, None)[0])

    def test_the_live_command_fails_without_the_thread(self):
        with tempfile.TemporaryDirectory() as directory:
            log = Path(directory, "compositor.log")
            log.write_text("")
            # This interpreter has no tuna-input thread.
            run = subprocess.run([sys.executable, str(HELPER), "live", str(os.getpid()), str(log)],
                                 capture_output=True, text=True)
            self.assertEqual(run.returncode, 1)
            self.assertIn("no tuna-input thread", run.stderr)

    def test_the_compositor_is_found_below_the_process_that_started_it(self):
        binary = "/t/debug/tuna-compositor"
        with tempfile.TemporaryDirectory() as proc:
            fake_process(proc, 10, 1, ["sudo", "setpriv", binary])
            fake_process(proc, 11, 10, ["sudo", "setpriv", binary])
            fake_process(proc, 12, 11, [binary, "--backend", "drm"])
            fake_process(proc, 13, 1, [binary])  # not this session's
            self.assertEqual(hw.descendant(10, binary, proc), 12)
            self.assertEqual(hw.descendant(12, binary, proc), 12)
            self.assertIsNone(hw.descendant(10, "/t/debug/other", proc))


class ConfigfsTest(unittest.TestCase):
    def test_cursor_planes_are_added_per_pipe_only_when_asked(self):
        self.assertNotIn("cursor", dual.configfs_script("/c", 2))
        script = dual.configfs_script("/c", 2, cursor_planes=True)
        for pipe in (0, 1):
            self.assertIn(f'echo 2 > "$C/planes/cursor{pipe}/type"', script)
            self.assertIn(f'ln -s "$C/crtcs/crtc{pipe}" "$C/planes/cursor{pipe}/possible_crtcs"', script)
        # A plane can only join a device before it is enabled.
        self.assertLess(script.index("planes/cursor1/type"), script.index('"$C/enabled"'))


class CombineTest(unittest.TestCase):
    def combine(self, *texts):
        with tempfile.TemporaryDirectory() as directory:
            paths = []
            for index, text in enumerate(texts):
                path = Path(directory, f"{index}.txt")
                if text is not None:
                    path.write_text(text)
                paths.append(str(path))
            out = Path(directory, "out/assertions.txt")
            run = subprocess.run([sys.executable, str(HELPER), "combine", str(out), *paths],
                                 capture_output=True, text=True)
            return run.returncode, out.read_text() if out.exists() else "", run.stderr

    @staticmethod
    def passing(index):
        return "".join(f"{gate} pass ok\n" for gate in hw.PASSES[index][1])

    def good(self):
        return [self.passing(index) for index in range(len(hw.PASSES))]

    def test_every_pass_succeeding_appends_the_one_gate(self):
        code, written, _ = self.combine(*self.good())
        self.assertEqual(code, 0)
        self.assertEqual(len(written.splitlines()), 1)
        self.assertTrue(written.startswith("D-CURSOR-PLANE-LANES pass "))

    def test_any_failed_gate_appends_nothing(self):
        for index in range(len(hw.PASSES)):
            texts = self.good()
            texts[index] += "D-OTHER fail broke\n"
            code, written, error = self.combine(*texts)
            self.assertEqual((code, written), (1, ""))
            self.assertIn("D-OTHER", error)

    def test_a_pass_that_stopped_early_or_never_ran_appends_nothing(self):
        for index in range(len(hw.PASSES)):
            for text in (None, "", "\n".join(self.passing(index).splitlines()[:-1])):
                texts = self.good()
                texts[index] = text
                code, written, _ = self.combine(*texts)
                self.assertEqual((code, written), (1, ""), (index, text))


class CiWiringTest(unittest.TestCase):
    """The flag-on passes reach the ledger as one gate and no gate twice."""

    def test_the_idle_and_scroll_passes_run_with_the_flag_and_are_combined(self):
        ci = (ROOT / ".github/workflows/ci.yml").read_text()
        for script, name in (("tuna-idle-wakeups-proof", "idle-wakeups-hw-cursor"),
                             ("tuna-scroll-parity-proof", "scroll-parity-hw-cursor")):
            out = f"drm-smoke-artifacts/{name}"
            self.assertRegex(ci, r'TUNA_HW_CURSOR: "1"\n        run: (/usr/bin/python3 )?'
                             rf"scripts/{script} --artifacts {out} --assertions {out}/assertions.txt\n")
            self.assertIn(f"ledger-in/drm-smoke/{name}/assertions.txt", ci)
            self.assertNotIn(f"--assertions ledger-in/drm-smoke/{name}", ci)

    def test_the_gate_needs_the_idle_budget_and_scroll_parity(self):
        required = dict(hw.PASSES)
        self.assertEqual(required["tuna-idle-wakeups-proof"], ("D-IDLE-WAKEUPS",))
        self.assertEqual(required["tuna-scroll-parity-proof"], ("G-SCROLL-PARITY",))

    def test_both_proofs_check_that_the_flag_reached_the_compositor(self):
        idle = (ROOT / "scripts/tuna-idle-wakeups-proof").read_text()
        # The idle gate is checked through $ID, not a literal gate name:
        # D-IDLE-WAKEUPS for the GTK shell, D-IDLE-WAKEUPS-RUNA with
        # --shell runa (320b8ba made the call use $ID so the runa pass
        # records under its own gate).
        self.assertIn("ID=D-IDLE-WAKEUPS\n", idle)
        self.assertIn("ID=D-IDLE-WAKEUPS-RUNA", idle)
        self.assertIn("hw_cursor_live \"$ID\"\n", idle)
        self.assertIn("hw_cursor_live D-ANIMATIONS-SOFTWARE\n", idle)
        self.assertLess(idle.index("hw_cursor_live \"$ID\""),
                        idle.index("hw_cursor_live D-ANIMATIONS-SOFTWARE"))
        self.assertLess(idle.rindex("hw_cursor_live "), idle.index("\npass D-ANIMATIONS-SOFTWARE "))
        self.assertNotIn("TUNA_COMPOSITOR_STATE=", idle)
        scroll = (ROOT / "scripts/tuna-scroll-parity-proof").read_text()
        self.assertIn("hw.live_problems(", scroll)

    def test_the_flag_on_lines_stay_out_of_the_ledgers_files(self):
        ci = (ROOT / ".github/workflows/ci.yml").read_text()
        self.assertIn("--artifacts drm-smoke-artifacts/dual-hw-cursor\n", ci)
        self.assertIn("--out hotplug-artifacts/dock-monitors-hw-cursor\n", ci)
        self.assertIn("--assertions ledger-in/hw-cursor-lanes/assertions.txt", ci)
        self.assertNotIn("--assertions ledger-in/hotplug/dock-monitors-hw-cursor", ci)
        self.assertNotIn("--assertions ledger-in/drm-smoke/dual-hw-cursor", ci)


class ColourProofTest(unittest.TestCase):
    """tuna-color-capture-proof's opt-in flag-on check, in colour-native."""

    def session(self, threads, log):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        proc = Path(tmp.name, "proc")
        for name in threads:
            Path(proc, "7", "task", name).mkdir(parents=True)
            Path(proc, "7", "task", name, "comm").write_text(name + "\n")
        path = Path(tmp.name, "compositor.log")
        path.write_text(log)
        return proc, path

    def receipt(self, environ, threads, log=""):
        proc, path = self.session(threads, log)
        return hw.colour_receipt(environ, 7, path, "original", proc=proc)

    def test_without_the_flag_nothing_is_checked(self):
        self.assertIsNone(self.receipt({}, ["tuna-compositor"], REFUSAL))

    def test_the_thread_and_a_clean_log_pass_with_no_plane_in_use(self):
        got = self.receipt({"TUNA_HW_CURSOR": "1"}, THREADS)
        self.assertEqual((got["lifecycle"], got["problems"]), ("original", []))

    def test_no_thread_or_a_refused_plane_call_is_a_problem(self):
        got = self.receipt({"TUNA_HW_CURSOR": "1"}, ["tuna-compositor"], REFUSAL + "\n")
        self.assertEqual(len(got["problems"]), 2, got)
        self.assertIn("no tuna-input thread", got["problems"][0])

    def test_the_proof_checks_each_lifecycle_and_the_job_runs_it_with_the_flag(self):
        proof = (ROOT / "scripts/tuna-color-capture-proof").read_text()
        self.assertIn("drm_hw_cursor.colour_receipt(", proof)
        self.assertLess(proof.index("def verify_core():"), proof.index("    check_hw_cursor()\n"))
        self.assertIn("'hw-cursor.json'", proof)
        ci = (ROOT / ".github/workflows/ci.yml").read_text()
        job = ci[ci.index("\n  colour-native:\n"):ci.index("\n  hotplug:\n")]
        self.assertRegex(job, r'artifacts "\$ARTIFACTS/colour-hdr" && TUNA_HW_CURSOR=1 python3 scripts/tuna-color-capture-proof '
                              r'--backend drm --hdr .*--artifacts "\$ARTIFACTS/colour-hdr-hw-cursor" && TUNA_SDR_SCANOUT=1')


class InstalledVmTest(unittest.TestCase):
    """The flag-on check of marlin-vm's integration leg (#1931), from what
    the guest probe `app-hw-cursor` read in the installed session."""

    def sample(self, **changes):
        return {"flag": "1", "pid": 7, "threads": THREADS, "log": "", **changes}

    def test_without_the_flag_nothing_is_checked(self):
        for sample in (self.sample(flag=None, threads=["tuna-compositor"], log=REFUSAL), {"flag": None},
                       self.sample(flag="0", threads=[])):
            self.assertIsNone(hw.guest_receipt(sample, "app-integration"))

    def test_the_thread_and_a_clean_log_pass_with_no_plane_in_use(self):
        got = hw.guest_receipt(self.sample(log="tuna-compositor: drm: Virtual-1: cursor plane in use\n"),
                               "app-integration")
        self.assertEqual(got, {"lifecycle": "app-integration", "pid": 7, "flag": "TUNA_HW_CURSOR=1",
                               "thread": "tuna-input", "problems": []})

    def test_a_missing_thread_is_a_problem(self):
        got = hw.guest_receipt(self.sample(threads=["tuna-compositor"]), "app-integration")
        self.assertEqual(len(got["problems"]), 1, got)
        self.assertIn("no tuna-input thread", got["problems"][0])

    def test_a_refused_plane_call_is_a_problem(self):
        got = hw.guest_receipt(self.sample(log="unrelated\n" + REFUSAL + "\n"), "app-integration")
        self.assertEqual(got["problems"], [REFUSAL])

    def test_no_compositor_process_is_a_problem(self):
        got = hw.guest_receipt(self.sample(pid=None, threads=[]), "app-integration")
        self.assertEqual(len(got["problems"]), 1, got)
        self.assertIn("tuna-compositor process", got["problems"][0])

    def test_only_the_flagged_legs_and_tuna_reference_set_the_flag(self):
        lane = ROOT / "packaging/marlin/vm-lane"
        flagged = ("Containerfile.protocol-clients", "Containerfile.colour", "Containerfile.explicit-sync",
                   "Containerfile.lifecycle", "Containerfile.autotz", "Containerfile.core-apps",
                   "Containerfile.suite-search", "Containerfile.smartcard-hw-cursor")
        for name in flagged:
            self.assertRegex((lane / name).read_text(),
                             r"TUNA_HW_CURSOR=1\\n.*>> /usr/share/tuna-vm/environment\.conf", name)
        reference = (lane / "Containerfile.reference").read_text()
        self.assertEqual(reference.count("TUNA_HW_CURSOR=1"), 1)
        # The header and the lifecycle reference must say the pair is no longer
        # identical apart from the saved session.
        header = " ".join(reference.split("ARG BASE_IMAGE", 1)[0].replace("# ", " ").split())
        self.assertNotIn("only the fixture account's saved session differs", header)
        self.assertIn("The Tuna member alone also sets TUNA_HW_CURSOR (#1931, ADR 0015); "
                      "GNOME does not read it.", header)
        lifecycle = " ".join((ROOT / "docs/vm-lifecycle.md").read_text().split())
        self.assertNotIn("Only the CI fixture's `tuna-test` UID 1000 AccountsService session selection differs",
                         lifecycle)
        self.assertIn("no longer a comparison between otherwise identical images", lifecycle)
        self.assertIn("`TUNA_HW_CURSOR=1`", lifecycle)
        self.assertRegex(
            reference,
            r"printf '%s\\n' TUNA_FORCE_ANIMATIONS=1 TUNA_SHELL_BIN=/usr/bin/tuna-shell-gtk \\\n\s+"
            r'> /usr/lib/environment\.d/90-tuna-vm-reference\.conf \\\n'
            r'\s+&& if \[ "\$REFERENCE_SESSION" = tuna \]; then \\\n'
            r'\s+echo TUNA_HW_CURSOR=1 > /usr/lib/environment\.d/91-tuna-vm-hw-cursor\.conf; \\\n'
            r'\s+fi \\\n',
        )
        others = [path for path in sorted(lane.glob("Containerfile*"))
                  if path.name not in (*flagged, "Containerfile.reference")]
        self.assertEqual([path.name for path in others],
                         ["Containerfile", "Containerfile.published", "Containerfile.smartcard"])
        for other in others:
            self.assertNotIn("TUNA_HW_CURSOR", other.read_text(), other.name)
        ci = (ROOT / ".github/workflows/ci.yml").read_text()
        self.assertRegex(ci, r'if \[\[ "\$MATRIX_PROFILE" == integration \]\]; then\n\s+sudo podman build -f '
                             r'packaging/marlin/vm-lane/Containerfile\.protocol-clients ')
        self.assertEqual(ci.count("Containerfile.protocol-clients"), 1)
        self.assertRegex(ci, r'if \[\[ "\$MATRIX_PROFILE" == lifecycle \]\]; then\n\s+sudo podman build -f '
                             r'packaging/marlin/vm-lane/Containerfile\.lifecycle ')
        self.assertEqual(ci.count("Containerfile.lifecycle"), 1)
        self.assertRegex(ci, r'if \[\[ "\$MATRIX_PROFILE" == autotz \]\]; then\n\s+sudo podman build -f '
                             r'packaging/marlin/vm-lane/Containerfile\.autotz ')
        self.assertEqual(ci.count("Containerfile.autotz"), 1)
        self.assertRegex(ci, r'if \[\[ "\$MATRIX_PROFILE" == suite-search \]\]; then\n\s+sudo podman build -f '
                             r'packaging/marlin/vm-lane/Containerfile\.suite-search ')
        self.assertEqual(ci.count("Containerfile.suite-search"), 1)

    def test_the_probe_and_the_lane_read_it_back_into_the_integration_artifacts(self):
        probe = (ROOT / "packaging/marlin/vm-lane/tuna-vm-app-integration").read_text()
        self.assertIn('action == "app-hw-cursor"', probe)
        self.assertIn("TUNA_HW_CURSOR", probe)
        lane = (ROOT / "scripts/lib/vm_app_integration.py").read_text()
        self.assertIn("drm_hw_cursor.guest_receipt(", lane)
        self.assertIn('"hw-cursor.json"', lane)
        self.assertIn("TUNA_HW_CURSOR=1 did not reach the compositor", lane)
        self.assertNotIn('"V-HW-CURSOR', lane)


class ColourLegTest(unittest.TestCase):
    """The flag-on check of marlin-vm's colour leg (#1931): the guest helper's
    `hw-cursor` action reads the compositor, colour_vm.py judges it."""

    @staticmethod
    def helper():
        return runpy.run_path(str(ROOT / "packaging/marlin/vm-lane/tuna-vm-colour"), run_name="helper")

    def probe(self, environ, threads, journal, returncode=None):
        namespace = self.helper()
        with tempfile.TemporaryDirectory() as proc:
            task = Path(proc, "7")
            task.joinpath("task").mkdir(parents=True)
            task.joinpath("environ").write_bytes(environ)
            for number, name in enumerate(threads):
                task.joinpath("task", str(number)).mkdir()
                task.joinpath("task", str(number), "comm").write_text(name + "\n")
            real_path = namespace["Path"]
            # journalctl --grep exits 1 when nothing matches.
            matched = "cursor plane " in journal
            run = types.SimpleNamespace(stdout=journal if matched else "", stderr="boom",
                                        returncode=(0 if matched else 1) if returncode is None else returncode)
            with mock.patch.dict(namespace["hw_cursor"].__globals__, {
                    "Path": lambda *parts: real_path(proc, *parts[1:]) if parts[:1] == ("/proc",) else real_path(*parts)}), \
                    mock.patch.object(namespace["subprocess"], "run", return_value=run):
                return namespace["hw_cursor"]({"pid": 7})

    def test_without_the_flag_the_guest_reads_nothing_more(self):
        for environ in (b"A=b\0", b"TUNA_HW_CURSOR=0\0"):
            got = self.probe(environ, ["tuna-compositor"], "x: cursor plane y\n")
            self.assertEqual(set(got), {"flag"})
            self.assertIsNone(hw.guest_receipt(got, "native-colour"))

    def test_the_guest_reports_the_thread_and_the_refused_lines_with_the_flag(self):
        journal = "noise\n" + REFUSAL + "\n"
        got = self.probe(b"TUNA_HW_CURSOR=1\0", ["tuna-compositor", "tuna-input"], journal)
        self.assertEqual((got["flag"], got["pid"], got["threads"], got["log"]),
                         ("1", 7, THREADS, REFUSAL))
        self.assertEqual(hw.guest_receipt(got, "native-colour")["problems"], [REFUSAL])
        got = self.probe(b"TUNA_HW_CURSOR=1\0", ["tuna-compositor"], "noise\n")
        self.assertEqual(len(hw.guest_receipt(got, "native-colour")["problems"]), 1)
        got = self.probe(b"TUNA_HW_CURSOR=1\0", THREADS, "noise\n")
        self.assertEqual(hw.guest_receipt(got, "native-colour")["problems"], [])

    def test_an_empty_grep_is_a_healthy_boot_and_a_failed_journalctl_is_not(self):
        got = self.probe(b"TUNA_HW_CURSOR=1\0", THREADS, "noise\n")
        self.assertEqual(got["log"], "")
        with self.assertRaisesRegex(RuntimeError, "journalctl failed: boom"):
            self.probe(b"TUNA_HW_CURSOR=1\0", THREADS, "noise\n", returncode=2)

    def test_the_payload_carries_the_module_the_capture_proof_imports(self):
        import colour_vm
        self.assertIn("scripts/lib/drm_hw_cursor.py", colour_vm.source_files(ROOT))
        self.assertIn("import drm_hw_cursor", (ROOT / "scripts/tuna-color-capture-proof").read_text())

    def test_the_host_budget_outlasts_the_guest_journal_read_and_the_grace(self):
        import colour_vm
        import vm_guest_agent
        helper = (ROOT / "packaging/marlin/vm-lane/tuna-vm-colour").read_text()
        guest = int(re.search(r"errors='replace', timeout=(\d+)\)", helper).group(1))
        self.assertGreater(colour_vm.HW_CURSOR_BUDGET, guest + vm_guest_agent.GuestAgent.RETIREMENT_GRACE)
        self.assertIn("timeout=HW_CURSOR_BUDGET", (ROOT / "scripts/lib/colour_vm.py").read_text())

    def test_the_layer_the_action_and_the_host_check_agree(self):
        lane = ROOT / "packaging/marlin/vm-lane"
        helper = (lane / "tuna-vm-colour").read_text()
        self.assertIn("'hw-cursor': {'nonce'}", helper)
        host = (ROOT / "scripts/lib/colour_vm.py").read_text()
        self.assertIn("drm_hw_cursor.guest_receipt(invoke('hw-cursor', bounded=False, timeout=HW_CURSOR_BUDGET), 'native-colour')", host)
        self.assertIn("'hw-cursor.json'", host)
        self.assertIn("'--grep', 'cursor plane '", helper)
        self.assertIn("TUNA_HW_CURSOR=1 did not reach the compositor", host)
        self.assertNotIn("D-CURSOR", host)

    def lifecycle(self, *argv):
        """Run the guest agent's root entry point (tuna-vm-lifecycle) on `argv`
        with the helper it dispatches to stubbed out. Returns the helper's
        command lines and what main() printed."""
        lifecycle = ROOT / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
        owner = types.SimpleNamespace(pw_uid=1000)
        with mock.patch("pwd.getpwnam", return_value=owner):
            namespace = runpy.run_path(str(lifecycle), run_name="lifecycle")
        calls = []

        def run(command, **options):
            calls.append((command, options))
            return types.SimpleNamespace(stdout='{"flag": "1"}', stderr="", returncode=0)

        out = io.StringIO()
        with mock.patch.object(namespace["subprocess"], "run", run), \
                mock.patch.object(namespace["os"], "geteuid", return_value=0), \
                mock.patch.object(sys, "argv", ["tuna-vm-lifecycle", *argv]), \
                contextlib.redirect_stdout(out):
            namespace["main"]()
        return calls, out.getvalue()

    def test_the_lifecycle_entry_point_dispatches_hw_cursor_to_the_colour_helper(self):
        calls, printed = self.lifecycle("colour", "hw-cursor", '{"nonce": "n"}')
        self.assertEqual([call[0] for call in calls],
                         [["/usr/libexec/tuna-vm-colour", "hw-cursor", '{"nonce": "n"}']])
        self.assertEqual(printed.strip(), '{"flag": "1"}')
        # It must wait longer than the helper's own journal read.
        helper = (ROOT / "packaging/marlin/vm-lane/tuna-vm-colour").read_text()
        read = int(re.search(r"errors='replace', timeout=(\d+)\)", helper).group(1))
        self.assertGreater(calls[0][1]["timeout"], read)

    def test_the_lifecycle_entry_point_still_refuses_an_unknown_colour_operation(self):
        with self.assertRaisesRegex(ValueError, "colour requires one fixed operation"):
            self.lifecycle("colour", "hw-cursors", "{}")

    def test_every_operation_the_host_and_the_helper_know_passes_the_lifecycle_allowlist(self):
        import ast
        helper = (ROOT / "packaging/marlin/vm-lane/tuna-vm-colour").read_text()
        schemas = next(node.value for node in ast.walk(ast.parse(helper))
                       if isinstance(node, ast.Assign) and getattr(node.targets[0], "id", "") == "SCHEMAS")
        operations = {key.value for key in schemas.keys}
        host = (ROOT / "scripts/lib/colour_vm.py").read_text()
        self.assertEqual(operations, set(re.findall(r"invoke\('([a-z-]+)'", host)))
        for operation in sorted(operations):
            with self.subTest(operation=operation):
                calls, _ = self.lifecycle("colour", operation, "{}")
                self.assertEqual(calls[0][0][:2], ["/usr/libexec/tuna-vm-colour", operation])


class ExplicitSyncLegTest(unittest.TestCase):
    """The flag-on check of marlin-vm's explicit-sync leg (#1931): the guest
    helper's `hw-cursor` action reads both compositors, explicit_sync_vm.py
    judges them."""

    HELPER = ROOT / "scripts/lib/tuna-explicit-sync-guest.py"

    @classmethod
    def helper(cls):
        return runpy.run_path(str(cls.HELPER), run_name="helper")

    def probe(self, environs, threads, journal, proof_log, returncode=None):
        """`environs` and `threads` map the display (pid 7) and proof (pid 8)
        compositors to their /proc data."""
        namespace = self.helper()
        with tempfile.TemporaryDirectory() as root:
            proc = Path(root, "proc")
            for pid, environ in environs.items():
                task = proc / str(pid)
                task.joinpath("task").mkdir(parents=True)
                task.joinpath("environ").write_bytes(environ)
                for number, name in enumerate(threads[pid]):
                    task.joinpath("task", str(number)).mkdir()
                    task.joinpath("task", str(number), "comm").write_text(name + "\n")
            directory = Path(root, "nonce")
            directory.mkdir()
            directory.joinpath("proof-compositor.log").write_text(proof_log)
            real_path = namespace["Path"]
            matched = "cursor plane " in journal
            run = types.SimpleNamespace(stdout=journal if matched else "", stderr="boom",
                                        returncode=(0 if matched else 1) if returncode is None else returncode)
            state = {"compositor": {"pid": 7}, "proof_instance": {"compositor": {"pid": 8}}}
            with mock.patch.dict(namespace["hw_cursor"].__globals__, {
                    "Path": lambda *parts: real_path(proc, *parts[1:]) if parts[:1] == ("/proc",) else real_path(*parts)}), \
                    mock.patch.object(namespace["subprocess"], "run", return_value=run):
                return namespace["hw_cursor"](directory, state)

    ON = b"TUNA_HW_CURSOR=1\0"

    def test_without_the_flag_the_guest_reads_nothing_more(self):
        got = self.probe({7: b"A=b\0", 8: b"TUNA_HW_CURSOR=0\0"}, {7: THREADS, 8: THREADS},
                         "x: cursor plane y\n", "x: cursor plane y\n")
        self.assertEqual(got, {"display": {"flag": None}, "proof": {"flag": "0"}})
        for sample in got.values():
            self.assertIsNone(hw.guest_receipt(sample, "native-explicit-sync-display"))

    def test_the_display_log_is_the_journal_and_the_proof_log_is_its_file(self):
        got = self.probe({7: self.ON, 8: self.ON}, {7: THREADS, 8: ["tuna-compositor"]},
                         "noise\n" + REFUSAL + "\n", "noise\n")
        self.assertEqual((got["display"]["pid"], got["display"]["threads"], got["display"]["log"]), (7, THREADS, REFUSAL))
        self.assertEqual((got["proof"]["pid"], got["proof"]["log"]), (8, ""))
        self.assertEqual(len(hw.guest_receipt(got["proof"], "native-explicit-sync-proof")["problems"]), 1)
        got = self.probe({7: self.ON, 8: self.ON}, {7: THREADS, 8: THREADS}, "noise\n", REFUSAL + "\n")
        self.assertEqual(hw.guest_receipt(got["display"], "native-explicit-sync-display")["problems"], [])
        self.assertEqual(hw.guest_receipt(got["proof"], "native-explicit-sync-proof")["problems"], [REFUSAL])

    def test_std_vga_has_no_cursor_plane_so_its_refusal_is_recorded_not_failed(self):
        # The display compositor of this leg runs on bochs-drm; the proof one
        # on virtio-gpu, whose plane must not be refused.
        got = self.probe({7: self.ON, 8: self.ON}, {7: THREADS, 8: THREADS}, REFUSAL + "\n", "")
        display = hw.guest_receipt(got["display"], "native-explicit-sync-display", refusals_expected=True)
        self.assertEqual((display["problems"], display["refused"]), ([], [REFUSAL]))
        # It still needs the thread and a compositor process.
        bare = dict(got["display"], threads=["tuna-compositor"])
        self.assertEqual(len(hw.guest_receipt(bare, "x", refusals_expected=True)["problems"]), 1)
        self.assertEqual(len(hw.guest_receipt(dict(bare, pid=None), "x", refusals_expected=True)["problems"]), 1)
        # The other legs' receipts keep their keys and still fail on a refusal.
        strict = hw.guest_receipt(got["display"], "native-explicit-sync-display")
        self.assertEqual((strict["problems"], "refused" in strict), ([REFUSAL], False))

    def test_an_empty_grep_is_a_healthy_boot_and_a_failed_journalctl_is_not(self):
        got = self.probe({7: self.ON, 8: self.ON}, {7: THREADS, 8: THREADS}, "noise\n", "")
        self.assertEqual(got["display"]["log"], "")
        with self.assertRaisesRegex(RuntimeError, "journalctl failed: boom"):
            self.probe({7: self.ON, 8: self.ON}, {7: THREADS, 8: THREADS}, "noise\n", "", returncode=2)

    def test_the_proof_compositor_inherits_the_flag_the_display_compositor_holds(self):
        guest = self.HELPER.read_text()
        self.assertIn("if hw_cursor_flag(owner['pid']) == '1':\n            comp_env['TUNA_HW_CURSOR'] = '1'", guest)

    def test_the_host_budget_outlasts_the_guest_journal_read_and_the_grace(self):
        import explicit_sync_vm
        import vm_guest_agent
        guest = int(re.search(r"errors='replace', timeout=(\d+)\)", self.HELPER.read_text()).group(1))
        self.assertGreater(explicit_sync_vm.HW_CURSOR_BUDGET, guest + vm_guest_agent.GuestAgent.RETIREMENT_GRACE)
        self.assertIn("timeout=HW_CURSOR_BUDGET", (ROOT / "scripts/lib/explicit_sync_vm.py").read_text())

    def test_the_layer_the_action_and_the_host_check_agree(self):
        helper = self.HELPER.read_text()
        self.assertIn("'hw-cursor': {'nonce'}", helper)
        host = (ROOT / "scripts/lib/explicit_sync_vm.py").read_text()
        self.assertIn("'native-explicit-sync-display', refusals_expected=True)", host)
        self.assertIn("drm_hw_cursor.guest_receipt(sample['proof'], 'native-explicit-sync-proof')", host)
        self.assertIn("'hw-cursor.json'", host)
        self.assertIn("'--grep', 'cursor plane '", helper)
        self.assertIn("TUNA_HW_CURSOR=1 did not reach the compositor", host)
        self.assertNotIn("D-CURSOR", host)

    def test_every_operation_the_host_and_the_helper_know_passes_the_lifecycle_allowlist(self):
        import ast
        schemas = next(node.value for node in ast.walk(ast.parse(self.HELPER.read_text()))
                       if isinstance(node, ast.Assign) and getattr(node.targets[0], "id", "") == "SCHEMAS")
        operations = {key.value for key in schemas.keys}
        host = (ROOT / "scripts/lib/explicit_sync_vm.py").read_text()
        self.assertEqual(operations, set(re.findall(r"invoke\('([a-z-]+)'", host)))
        lifecycle = (ROOT / "packaging/marlin/vm-lane/tuna-vm-lifecycle").read_text()
        allowed = re.search(r'elif action == "explicit-sync":\n\s+if len\(sys.argv\) != 4 or sys.argv\[2\] not in \{([^}]*)\}', lifecycle)
        self.assertEqual(set(re.findall(r'"([a-z-]+)"', allowed.group(1))), operations)


class TunaReferenceLegTest(unittest.TestCase):
    """The flag-on check of marlin-vm's tuna-reference leg (#1931): the guest
    helper's `hw-cursor` operation reads the compositor, and
    native_reference_lane judges it for profile == 'tuna' only."""

    HELPER = ROOT / "packaging/marlin/vm-lane/tuna-vm-gnome-reference"
    LANE = ROOT / "scripts/tuna-vm-lane"

    @classmethod
    def helper(cls):
        loader = importlib.machinery.SourceFileLoader("tuna_vm_gnome_reference_hw_cursor", str(cls.HELPER))
        spec = importlib.util.spec_from_loader(loader.name, loader)
        module = importlib.util.module_from_spec(spec)
        loader.exec_module(module)
        return module

    @classmethod
    def lane_module(cls):
        loader = importlib.machinery.SourceFileLoader("tuna_vm_lane_hw_cursor", str(cls.LANE))
        spec = importlib.util.spec_from_loader(loader.name, loader)
        module = importlib.util.module_from_spec(spec)
        loader.exec_module(module)
        return module

    def probe(self, profile, environ, threads, journal, returncode=None, candidates=None):
        guest = self.helper()
        with tempfile.TemporaryDirectory() as proc:
            task = Path(proc, "7")
            task.joinpath("task").mkdir(parents=True)
            task.joinpath("environ").write_bytes(environ)
            for number, name in enumerate(threads):
                task.joinpath("task", str(number)).mkdir()
                task.joinpath("task", str(number), "comm").write_text(name + "\n")
            real_path = guest.Path
            matched = "cursor plane " in journal
            run_result = types.SimpleNamespace(
                stdout=journal if matched else "",
                stderr="boom",
                returncode=(0 if matched else 1) if returncode is None else returncode,
            )
            found = [{"pid": 7, "uid": 1000, "exe": "/usr/bin/tuna-compositor"}] if candidates is None else candidates
            with mock.patch.object(guest, "process_candidates", return_value=found) as proc_cand, \
                    mock.patch.object(guest, "Path",
                                      side_effect=lambda *parts: real_path(proc, *parts[1:]) if parts[:1] == ("/proc",) else real_path(*parts)), \
                    mock.patch.object(guest.subprocess, "run", return_value=run_result) as sub_run:
                result = guest.hw_cursor_state({"profile": profile, "budget_s": 20}, guest.Deadline(20))
            return result, proc_cand, sub_run

    def test_gnome_profile_returns_null_flag_without_reading_compositor(self):
        got, proc_cand, sub_run = self.probe("gnome", b"TUNA_HW_CURSOR=1\0", THREADS, REFUSAL + "\n")
        self.assertEqual(got, {"flag": None})
        proc_cand.assert_not_called()
        sub_run.assert_not_called()
        self.assertIsNone(hw.guest_receipt(got, "native-tuna-reference"))

    def test_without_the_flag_the_guest_reads_nothing_more(self):
        for environ, expected in ((b"A=b\0", None), (b"TUNA_HW_CURSOR=0\0", "0")):
            got, proc_cand, sub_run = self.probe("tuna", environ, ["tuna-compositor"], "x: cursor plane y\n")
            self.assertEqual(got, {"flag": expected})
            proc_cand.assert_called_once()
            sub_run.assert_not_called()
            self.assertIsNone(hw.guest_receipt(got, "native-tuna-reference"))

    def test_the_guest_reports_the_thread_and_the_refused_lines_with_the_flag(self):
        journal = "noise\n" + REFUSAL + "\n"
        got, _, sub_run = self.probe("tuna", b"TUNA_HW_CURSOR=1\0", THREADS, journal)
        self.assertEqual(got, {"flag": "1", "pid": 7, "threads": THREADS, "log": REFUSAL})
        sub_run.assert_called_once_with(
            ["journalctl", "--boot", "--no-pager", "--output=cat", "--grep", "cursor plane "],
            capture_output=True, text=True, errors="replace", timeout=10)
        self.assertEqual(hw.guest_receipt(got, "native-tuna-reference")["problems"], [REFUSAL])
        got, _, _ = self.probe("tuna", b"TUNA_HW_CURSOR=1\0", ["tuna-compositor"], "noise\n")
        self.assertEqual(len(hw.guest_receipt(got, "native-tuna-reference")["problems"]), 1)
        got, _, _ = self.probe("tuna", b"TUNA_HW_CURSOR=1\0", THREADS, "noise\n")
        self.assertEqual(hw.guest_receipt(got, "native-tuna-reference")["problems"], [])

    def test_an_empty_grep_is_a_healthy_boot_and_a_failed_journalctl_is_not(self):
        got, _, _ = self.probe("tuna", b"TUNA_HW_CURSOR=1\0", THREADS, "noise\n")
        self.assertEqual(got["log"], "")
        with self.assertRaisesRegex(RuntimeError, "journalctl failed: boom"):
            self.probe("tuna", b"TUNA_HW_CURSOR=1\0", THREADS, "noise\n", returncode=2)
        guest = self.helper()
        with tempfile.TemporaryDirectory() as proc:
            task = Path(proc, "7")
            task.joinpath("task").mkdir(parents=True)
            task.joinpath("environ").write_bytes(b"TUNA_HW_CURSOR=1\0")
            real_path = guest.Path
            bad_one = types.SimpleNamespace(stdout="unexpected\n", stderr="boom", returncode=1)
            with mock.patch.object(guest, "process_candidates", return_value=[{"pid": 7}]), \
                    mock.patch.object(guest, "Path",
                                      side_effect=lambda *parts: real_path(proc, *parts[1:]) if parts[:1] == ("/proc",) else real_path(*parts)), \
                    mock.patch.object(guest.subprocess, "run", return_value=bad_one):
                with self.assertRaisesRegex(RuntimeError, "journalctl failed: boom"):
                    guest.hw_cursor_state({"profile": "tuna", "budget_s": 20}, guest.Deadline(20))

    def test_missing_or_ambiguous_compositor_fails(self):
        for candidates in ([], [{"pid": 7}, {"pid": 8}]):
            with self.subTest(candidates=candidates):
                with self.assertRaisesRegex(RuntimeError, "tuna-compositor"):
                    self.probe("tuna", b"TUNA_HW_CURSOR=1\0", THREADS, "", candidates=candidates)

    def test_the_guest_agent_allows_hw_cursor_for_gnome_reference(self):
        import vm_guest_agent
        actor = vm_guest_agent.GuestAgent.__new__(vm_guest_agent.GuestAgent)
        actor.poisoned, actor.pending_guest_pid, actor.guest_exec_state = False, None, "none"
        actor._caller_deadline = None
        started = []

        def command(name, **kwargs):
            if name == "guest-exec":
                started.append((kwargs["path"], kwargs["arg"]))
                return {"pid": 53}
            return {"exited": True, "exitcode": 0, "out-data": "eyJmbGFnIjogIjEifQ=="}

        with mock.patch.object(actor, "command", side_effect=command):
            got = actor.run("gnome-reference", "hw-cursor",
                            json.dumps({"profile": "tuna", "budget_s": 20}), timeout=25)
        self.assertEqual(got, {"flag": "1"})
        self.assertEqual(started, [("/usr/libexec/tuna-vm-gnome-reference",
                                    ["hw-cursor", json.dumps({"profile": "tuna", "budget_s": 20})])])
        with mock.patch.object(actor, "command") as refused:
            with self.assertRaises(ValueError):
                actor.run("gnome-reference", "hw-cursor", "{}", timeout=31)
            refused.assert_not_called()

    def _run_native_reference_lane(self, profile_arg, sample):
        lane = self.lane_module()
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory, "out")
            out.mkdir()
            calls = []
            vm = mock.Mock()
            vm.poll.return_value = 0

            class FakeQmp:
                def __init__(self, _):
                    pass

                def cmd(self, name, **kwargs):
                    calls.append(("qmp", name))

            class FakeAgent:
                def __init__(self, _):
                    pass

                def run(self, action, operation, payload, timeout=None):
                    calls.append(("agent.run", action, operation, json.loads(payload), timeout))
                    return sample

                def close(self):
                    calls.append(("agent.close",))

            def fake_wm(qmp, agent, out_dir, record, **kwargs):
                calls.append(("wm", kwargs["profile"]))
                record("V-WM-REFERENCE", True, "ok")

            def fake_aids(qmp, agent, out_dir, **kwargs):
                calls.append(("aids", kwargs["profile"]))
                return {"complete": True, "error": None}

            def fake_prefs(qmp, agent, out_dir, **kwargs):
                calls.append(("prefs", kwargs["profile"]))
                return {"complete": True, "error": None}

            args = argparse.Namespace(
                profile=profile_arg,
                disk=str(Path(directory, "disk.raw")),
                out=str(out),
                timeout=60,
                meta=["commit=" + "c" * 40],
                reference_base_evidence=None,
            )
            fake_aids_mod = types.SimpleNamespace(collect_reference=fake_aids)
            fake_prefs_mod = types.SimpleNamespace(collect_reference=fake_prefs)
            error = None
            with mock.patch.object(lane, "boot", return_value=(vm, "qmp.sock", "serial.log", True, "agent.sock")), \
                    mock.patch.object(lane.baseline, "Qmp", FakeQmp), \
                    mock.patch.object(lane, "gdm_login"), \
                    mock.patch.object(lane, "run_wm_reference", fake_wm), \
                    mock.patch.object(lane.guest_agent, "GuestAgent", FakeAgent), \
                    mock.patch.dict(sys.modules, {"vm_input_aids": fake_aids_mod, "vm_a11y_prefs": fake_prefs_mod}):
                try:
                    lane.native_reference_lane(args)
                except SystemExit as raised:
                    error = raised
            receipt_path = out / "hw-cursor.json"
            receipt = json.loads(receipt_path.read_text()) if receipt_path.exists() else None
            assertions = (out / "assertions.txt").read_text()
            return calls, receipt, assertions, error

    def test_native_reference_lane_checks_hw_cursor_only_for_tuna(self):
        calls, receipt, assertions, error = self._run_native_reference_lane("gnome-reference", {"flag": None})
        self.assertIsNone(error)
        self.assertIsNone(receipt)
        self.assertEqual([c[0] for c in calls], ["wm", "aids", "prefs", "qmp", "agent.close"])
        self.assertNotIn("FAIL", assertions.upper())

        calls, receipt, assertions, error = self._run_native_reference_lane(
            "tuna-reference", {"flag": "1", "pid": 7, "threads": THREADS, "log": ""})
        self.assertIsNone(error)
        self.assertEqual(receipt, {"lifecycle": "native-tuna-reference", "pid": 7,
                                   "flag": "TUNA_HW_CURSOR=1", "thread": "tuna-input", "problems": []})
        self.assertEqual([c[0] for c in calls], ["wm", "aids", "prefs", "agent.run", "qmp", "agent.close"])
        self.assertEqual(calls[3], ("agent.run", "gnome-reference", "hw-cursor",
                                    {"profile": "tuna", "budget_s": 20}, 25))
        self.assertNotIn("FAIL", assertions.upper())

    def test_native_reference_lane_fails_without_flag_or_on_hw_cursor_problems(self):
        calls, receipt, assertions, error = self._run_native_reference_lane("tuna-reference", {"flag": None})
        self.assertIsNotNone(error)
        self.assertIsNone(receipt)
        self.assertNotIn(("qmp", "quit"), calls)
        self.assertIn("V-NATIVE-REFERENCE fail TUNA_HW_CURSOR=1 did not reach the compositor", assertions)

        calls, receipt, assertions, error = self._run_native_reference_lane(
            "tuna-reference", {"flag": "1", "pid": 7, "threads": ["tuna-compositor"], "log": ""})
        self.assertIsNotNone(error)
        self.assertEqual(len(receipt["problems"]), 1)
        self.assertIn("no tuna-input thread", receipt["problems"][0])
        self.assertNotIn(("qmp", "quit"), calls)
        self.assertIn("V-NATIVE-REFERENCE fail TUNA_HW_CURSOR=1 did not reach the compositor", assertions)


class LifecycleLegTest(unittest.TestCase):
    """The flag-on check of marlin-vm's lifecycle leg (#1931): the guest
    helper's `hw-cursor` action reads the compositor, scripts/tuna-vm-lane
    judges it and fails V-DISPLAY-MANAGER."""

    GUEST = ROOT / "packaging/marlin/vm-lane/tuna-vm-lifecycle"
    LANE = ROOT / "scripts/tuna-vm-lane"

    @classmethod
    def helper(cls):
        with mock.patch("pwd.getpwnam", return_value=types.SimpleNamespace(pw_uid=1000)):
            return runpy.run_path(str(cls.GUEST), run_name="lifecycle")

    @classmethod
    def lane_module(cls):
        loader = importlib.machinery.SourceFileLoader("tuna_vm_lane_lifecycle_hw_cursor", str(cls.LANE))
        spec = importlib.util.spec_from_loader(loader.name, loader)
        module = importlib.util.module_from_spec(spec)
        loader.exec_module(module)
        return module

    def probe(self, environ, threads, journal, returncode=0, processes=None):
        namespace = self.helper()
        found = [{"pid": 7, "uid": 1000, "executable": "tuna-compositor", "start_ticks": 1}] \
            if processes is None else processes
        with tempfile.TemporaryDirectory() as proc:
            task = Path(proc, "7")
            task.joinpath("task").mkdir(parents=True)
            task.joinpath("environ").write_bytes(environ)
            for number, name in enumerate(threads):
                task.joinpath("task", str(number)).mkdir()
                task.joinpath("task", str(number), "comm").write_text(name + "\n")
            real_path = Path
            fake_pathlib = types.SimpleNamespace(
                Path=lambda *parts: real_path(proc, *parts[1:]) if parts[:1] == ("/proc",) else real_path(*parts))
            run = types.SimpleNamespace(stdout=journal, stderr="boom", returncode=returncode)
            with mock.patch.dict(namespace["hw_cursor"].__globals__,
                                 {"inventory": lambda: {"processes": found}, "pathlib": fake_pathlib,
                                  "COMPOSITOR": "tuna-compositor"}), \
                    mock.patch.object(namespace["subprocess"], "run", return_value=run) as sub_run:
                return namespace["hw_cursor"](), sub_run

    def test_without_the_flag_the_guest_reads_nothing_more(self):
        for environ, expected in ((b"A=b\0", None), (b"TUNA_HW_CURSOR=0\0", "0")):
            got, sub_run = self.probe(environ, THREADS, "x: cursor plane y\n")
            self.assertEqual(got, {"flag": expected})
            sub_run.assert_not_called()
            self.assertIsNone(hw.guest_receipt(got, "lifecycle"))

    def test_the_guest_reports_the_thread_and_the_refused_lines_with_the_flag(self):
        got, sub_run = self.probe(b"TUNA_HW_CURSOR=1\0", THREADS, "noise\n" + REFUSAL + "\n")
        self.assertEqual(got, {"flag": "1", "pid": 7, "threads": sorted(THREADS), "log": REFUSAL})
        sub_run.assert_called_once_with(
            ["journalctl", "--boot", "--no-pager", "--output=cat", "--grep", "cursor plane "],
            capture_output=True, text=True, errors="replace", timeout=10)
        self.assertEqual(hw.guest_receipt(got, "lifecycle")["problems"], [REFUSAL])
        got, _ = self.probe(b"TUNA_HW_CURSOR=1\0", ["tuna-compositor"], "")
        self.assertEqual(len(hw.guest_receipt(got, "lifecycle")["problems"]), 1)
        got, _ = self.probe(b"TUNA_HW_CURSOR=1\0", THREADS, "")
        self.assertEqual(hw.guest_receipt(got, "lifecycle")["problems"], [])

    def test_an_empty_grep_is_a_healthy_boot_and_a_failed_journalctl_is_not(self):
        got, _ = self.probe(b"TUNA_HW_CURSOR=1\0", THREADS, "", returncode=1)
        self.assertEqual(got["log"], "")
        with self.assertRaisesRegex(RuntimeError, "journalctl failed: boom"):
            self.probe(b"TUNA_HW_CURSOR=1\0", THREADS, "", returncode=2)

    def test_no_compositor_or_two_of_them_is_an_error_not_a_pass(self):
        other = {"pid": 8, "uid": 1000, "executable": "tuna-shell-gtk", "start_ticks": 2}
        compositor = {"pid": 7, "uid": 1000, "executable": "tuna-compositor", "start_ticks": 1}
        for processes in ([], [other], [compositor, {**compositor, "pid": 9}]):
            with self.subTest(processes=processes), self.assertRaisesRegex(RuntimeError, "expected one"):
                self.probe(b"TUNA_HW_CURSOR=1\0", THREADS, "", processes=processes)
        got, _ = self.probe(b"TUNA_HW_CURSOR=1\0", THREADS, "", processes=[other, compositor])
        self.assertEqual(got["pid"], 7)

    def test_the_entry_point_dispatches_hw_cursor(self):
        namespace = self.helper()
        out = io.StringIO()
        with mock.patch.dict(namespace["main"].__globals__, {"hw_cursor": lambda: {"flag": "1"}}), \
                mock.patch.object(namespace["os"], "geteuid", return_value=0), \
                mock.patch.object(sys, "argv", ["tuna-vm-lifecycle", "hw-cursor"]), \
                contextlib.redirect_stdout(out):
            namespace["main"]()
        self.assertEqual(json.loads(out.getvalue()), {"flag": "1"})

    def judge(self, sample, error=None):
        lane = self.lane_module()
        calls = []

        class Agent:
            def run(self, action, *arguments, timeout=30):
                calls.append((action, arguments, timeout))
                if error is not None:
                    raise error
                return sample

        with tempfile.TemporaryDirectory() as out:
            problems = lane.hw_cursor_problems(Agent(), out)
            path = Path(out, "hw-cursor.json")
            receipt = json.loads(path.read_text()) if path.exists() else None
        self.assertEqual(calls, [("hw-cursor", (), 30)])
        return problems, receipt

    def test_the_lane_checks_nothing_and_writes_nothing_without_the_flag(self):
        self.assertEqual(self.judge({"flag": None}), ([], None))
        self.assertEqual(self.judge({"flag": "0"}), ([], None))

    def test_the_lane_keeps_the_receipt_and_passes_a_clean_session_without_a_plane(self):
        problems, receipt = self.judge({"flag": "1", "pid": 7, "threads": THREADS, "log": ""})
        self.assertEqual(problems, [])
        self.assertEqual(receipt, {"lifecycle": "lifecycle", "pid": 7, "flag": "TUNA_HW_CURSOR=1",
                                   "thread": "tuna-input", "problems": []})

    def test_the_lane_fails_without_the_thread_or_on_a_refused_plane_call(self):
        problems, receipt = self.judge({"flag": "1", "pid": 7, "threads": ["tuna-compositor"], "log": ""})
        self.assertEqual(len(problems), 1)
        self.assertTrue(problems[0].startswith("TUNA_HW_CURSOR=1 did not reach the compositor: "), problems)
        self.assertIn("tuna-input", problems[0])
        self.assertEqual(len(receipt["problems"]), 1)
        problems, _ = self.judge({"flag": "1", "pid": 7, "threads": THREADS, "log": REFUSAL})
        self.assertIn(REFUSAL, problems[0])

    def test_a_probe_that_cannot_read_the_compositor_fails(self):
        problems, receipt = self.judge(None, error=RuntimeError("guest exploded"))
        self.assertEqual(len(problems), 1)
        self.assertIn("guest exploded", problems[0])
        self.assertIsNone(receipt)

    def test_the_layer_and_the_lane_agree(self):
        layer = (ROOT / "packaging/marlin/vm-lane/Containerfile.lifecycle").read_text()
        self.assertRegex(layer, r"(?m)^ARG BASE_IMAGE=localhost/marlin-tuna-vm:ci\nFROM \$\{BASE_IMAGE\}$")
        self.assertRegex(layer, r"(?m)^RUN printf 'TUNA_HW_CURSOR=1\\n' >> /usr/share/tuna-vm/environment\.conf$")
        self.assertIn("Revert by deleting this.", layer)
        self.assertIn("#1931", layer)
        lane = self.LANE.read_text()
        self.assertEqual(lane.count("hw_cursor_problems("), 6)
        self.assertIn("hw_cursor_failures = hw_cursor_problems(agent, out)", lane)
        self.assertIn('record("V-DISPLAY-MANAGER", manager_ready and not hw_cursor_failures,', lane)
        self.assertNotIn("V-HW-CURSOR", lane)
        self.assertNotIn("D-CURSOR", lane)

    def test_the_check_runs_on_the_lifecycle_legs_own_boots_not_the_app_integration_boot(self):
        # The integration leg's `--app-integration` boot also has the default
        # `--profile lifecycle`, and `app_integration.run` already gates its flag
        # (`app-hw-cursor`, V-PROTOCOL-CLIENTS), so it is not gated a second time.
        lane = self.LANE.read_text()
        call = lane.index("hw_cursor_failures = hw_cursor_problems(agent, out)")
        guard = lane.rindex("if not a.published", 0, call)
        self.assertIn('a.profile == "lifecycle" and not a.app_integration', lane[guard:call])


class AutotzLegTest(unittest.TestCase):
    """The flag-on check of marlin-vm's autotz leg (#1931): scripts/tuna-vm-lane
    reuses tuna-vm-lifecycle's `hw-cursor` action with require_flag=True and
    fails V-DISPLAY-MANAGER unless TUNA_HW_CURSOR=1 reached the compositor."""

    LANE = ROOT / "scripts/tuna-vm-lane"

    @classmethod
    def lane_module(cls):
        loader = importlib.machinery.SourceFileLoader("tuna_vm_lane_autotz_hw_cursor", str(cls.LANE))
        spec = importlib.util.spec_from_loader(loader.name, loader)
        module = importlib.util.module_from_spec(spec)
        loader.exec_module(module)
        return module

    def judge(self, sample, error=None):
        lane = self.lane_module()
        calls = []

        class Agent:
            def run(self, action, *arguments, timeout=30):
                calls.append((action, arguments, timeout))
                if error is not None:
                    raise error
                return sample

        with tempfile.TemporaryDirectory() as out:
            problems = lane.hw_cursor_problems(Agent(), out, label="autotz", require_flag=True)
            path = Path(out, "hw-cursor.json")
            receipt = json.loads(path.read_text()) if path.exists() else None
        self.assertEqual(calls, [("hw-cursor", (), 30)])
        return problems, receipt

    def test_the_lane_fails_and_writes_nothing_without_the_flag(self):
        for sample in ({"flag": None}, {"flag": "0"}):
            with self.subTest(sample=sample):
                problems, receipt = self.judge(sample)
                self.assertEqual(problems, ["TUNA_HW_CURSOR=1 did not reach the compositor"])
                self.assertIsNone(receipt)

    def test_the_lane_keeps_the_receipt_and_passes_a_clean_session_without_a_plane(self):
        problems, receipt = self.judge({"flag": "1", "pid": 7, "threads": THREADS, "log": ""})
        self.assertEqual(problems, [])
        self.assertEqual(receipt, {"lifecycle": "autotz", "pid": 7, "flag": "TUNA_HW_CURSOR=1",
                                   "thread": "tuna-input", "problems": []})

    def test_the_lane_fails_without_the_thread_or_on_a_refused_plane_call(self):
        problems, receipt = self.judge({"flag": "1", "pid": 7, "threads": ["tuna-compositor"], "log": ""})
        self.assertEqual(len(problems), 1)
        self.assertTrue(problems[0].startswith("TUNA_HW_CURSOR=1 did not reach the compositor: "), problems)
        self.assertIn("tuna-input", problems[0])
        self.assertEqual(receipt["lifecycle"], "autotz")
        self.assertEqual(len(receipt["problems"]), 1)
        problems, _ = self.judge({"flag": "1", "pid": 7, "threads": THREADS, "log": REFUSAL})
        self.assertIn(REFUSAL, problems[0])

    def test_a_probe_that_cannot_read_the_compositor_fails(self):
        problems, receipt = self.judge(None, error=RuntimeError("guest exploded"))
        self.assertEqual(len(problems), 1)
        self.assertIn("guest exploded", problems[0])
        self.assertIsNone(receipt)

    def test_the_layer_and_the_lane_agree(self):
        layer = (ROOT / "packaging/marlin/vm-lane/Containerfile.autotz").read_text()
        self.assertRegex(layer, r"(?m)^ARG BASE_IMAGE=localhost/marlin-tuna-vm:ci\nFROM \$\{BASE_IMAGE\}$")
        self.assertRegex(layer, r"(?m)^RUN printf 'TUNA_HW_CURSOR=1\\n' >> /usr/share/tuna-vm/environment\.conf$")
        self.assertIn("Revert by deleting this.", layer)
        self.assertIn("#1931", layer)
        self.assertIn("ADR 0015", layer)
        lane = self.LANE.read_text()
        call_text = 'hw_cursor_problems(agent, out, label="autotz", require_flag=True)'
        self.assertIn(f"hw_cursor_failures = {call_text}", lane)
        call = lane.index(call_text)
        guard = lane.rindex("if not a.published", 0, call)
        self.assertIn('a.profile == "autotz"', lane[guard:call])
        ci = (ROOT / ".github/workflows/ci.yml").read_text()
        self.assertRegex(
            ci,
            r'if \[\[ "\$MATRIX_PROFILE" == autotz \]\]; then\n'
            r'\s+sudo podman build -f packaging/marlin/vm-lane/Containerfile\.autotz \\\n'
            r'\s+-t localhost/marlin-tuna-vm-autotz:ci \.\n'
            r'\s+sudo podman tag localhost/marlin-tuna-vm-autotz:ci localhost/marlin-tuna-vm:ci\n'
            r'\s+fi',
        )

    def test_docs_account_for_flagged_and_unflagged_vm_legs(self):
        lifecycle = " ".join((ROOT / "docs/vm-lifecycle.md").read_text().split())
        self.assertNotIn("On that leg alone", lifecycle)
        self.assertIn("Containerfile.lifecycle", lifecycle)
        self.assertIn("Containerfile.autotz", lifecycle)
        self.assertIn("Containerfile.core-apps", lifecycle)
        self.assertIn("Containerfile.suite-search", lifecycle)
        self.assertIn("Containerfile.smartcard-hw-cursor", lifecycle)

        adr = " ".join((ROOT / "docs/adr/0015-off-main-loop-hardware-cursor.md").read_text().split())
        self.assertNotIn("the remaining `marlin-vm` leg, `gnome-reference`, is GNOME-only", adr)
        flagged_begin = adr.index("- With the flag, in these passes:")
        flagged_section = adr[flagged_begin:adr.index("- Without it:", flagged_begin)]
        self.assertIn("native-core-apps", flagged_section)
        self.assertIn("suite-search", flagged_section)
        self.assertIn("smartcard-unlock", flagged_section)
        regions = (
            ("Still open: the DRM", "which no run has recorded yet."),
            ("- Without it:", "- The nested lanes"),
            ("stays open for the DRM lanes", "### As read: the flag-on performance run"),
            ("- Open: the rest of (d)(ii)", "([runbook]"),
        )
        for start, end in regions:
            begin = adr.index(start)
            section = adr[begin:adr.index(end, begin)]
            self.assertIn("gnome-reference", section, f"gnome-reference missing in {start!r}")
            self.assertNotIn("smartcard-unlock", section, f"smartcard-unlock still open in {start!r}")
            self.assertNotIn("suite-search", section, f"suite-search still open in {start!r}")
            self.assertNotIn("native-core-apps", section, f"native-core-apps still open in {start!r}")


class SuiteSearchLegTest(unittest.TestCase):
    """The flag-on check of marlin-vm's report-only suite-search leg (#1931):
    scripts/tuna-vm-lane reuses tuna-vm-lifecycle's `hw-cursor` action with
    require_flag=True and fails V-DISPLAY-MANAGER unless TUNA_HW_CURSOR=1
    reached the compositor."""

    LANE = ROOT / "scripts/tuna-vm-lane"

    @classmethod
    def lane_module(cls):
        loader = importlib.machinery.SourceFileLoader("tuna_vm_lane_suite_search_hw_cursor", str(cls.LANE))
        spec = importlib.util.spec_from_loader(loader.name, loader)
        module = importlib.util.module_from_spec(spec)
        loader.exec_module(module)
        return module

    def judge(self, sample):
        lane = self.lane_module()
        calls = []

        class Agent:
            def run(self, action, *arguments, timeout=30):
                calls.append((action, arguments, timeout))
                return sample

        with tempfile.TemporaryDirectory() as out:
            problems = lane.hw_cursor_problems(Agent(), out, label="suite-search", require_flag=True)
            path = Path(out, "hw-cursor.json")
            receipt = json.loads(path.read_text()) if path.exists() else None
        self.assertEqual(calls, [("hw-cursor", (), 30)])
        return problems, receipt

    def test_the_lane_fails_and_writes_nothing_without_the_flag(self):
        self.assertEqual(self.judge({"flag": None}),
                         (["TUNA_HW_CURSOR=1 did not reach the compositor"], None))

    def test_the_lane_keeps_the_receipt_and_fails_on_a_refused_plane_call(self):
        problems, receipt = self.judge({"flag": "1", "pid": 7, "threads": THREADS, "log": ""})
        self.assertEqual((problems, receipt["lifecycle"]), ([], "suite-search"))
        problems, _ = self.judge({"flag": "1", "pid": 7, "threads": THREADS, "log": REFUSAL})
        self.assertIn(REFUSAL, problems[0])

    def test_the_layer_and_the_lane_agree(self):
        layer = (ROOT / "packaging/marlin/vm-lane/Containerfile.suite-search").read_text()
        self.assertRegex(layer, r"(?m)^ARG BASE_IMAGE=localhost/marlin-tuna-vm:ci\nFROM \$\{BASE_IMAGE\}$")
        self.assertRegex(layer, r"(?m)^RUN printf 'TUNA_HW_CURSOR=1\\n' >> /usr/share/tuna-vm/environment\.conf$")
        self.assertIn("Revert by deleting this.", layer)
        self.assertIn("#1931", layer)
        self.assertIn("ADR 0015", layer)
        lane = self.LANE.read_text()
        call_text = 'hw_cursor_problems(agent, out, label="suite-search", require_flag=True)'
        self.assertIn(f"hw_cursor_failures = {call_text}", lane)
        call = lane.index(call_text)
        guard = lane.rindex("if not a.published", 0, call)
        self.assertIn('a.profile == "suite-search"', lane[guard:call])
        ci = (ROOT / ".github/workflows/ci.yml").read_text()
        self.assertRegex(
            ci,
            r'if \[\[ "\$MATRIX_PROFILE" == suite-search \]\]; then\n'
            r'\s+sudo podman build -f packaging/marlin/vm-lane/Containerfile\.suite-search \\\n'
            r'\s+-t localhost/marlin-tuna-vm-suite-search:ci \.\n'
            r'\s+sudo podman tag localhost/marlin-tuna-vm-suite-search:ci localhost/marlin-tuna-vm:ci\n'
            r'\s+fi',
        )


class SmartcardUnlockLegTest(unittest.TestCase):
    """The flag-on check of marlin-vm's smartcard-unlock leg (#1931):
    scripts/tuna-vm-lane reuses tuna-vm-lifecycle's `hw-cursor` action with
    require_flag=True and fails V-DISPLAY-MANAGER unless TUNA_HW_CURSOR=1
    reached the compositor."""

    LANE = ROOT / "scripts/tuna-vm-lane"

    def judge(self, sample):
        loader = importlib.machinery.SourceFileLoader("tuna_vm_lane_smartcard_hw_cursor", str(self.LANE))
        spec = importlib.util.spec_from_loader(loader.name, loader)
        lane = importlib.util.module_from_spec(spec)
        loader.exec_module(lane)
        calls = []

        class Agent:
            def run(self, action, *arguments, timeout=30):
                calls.append((action, arguments, timeout))
                return sample

        with tempfile.TemporaryDirectory() as out:
            problems = lane.hw_cursor_problems(Agent(), out, label="smartcard-unlock", require_flag=True)
            path = Path(out, "hw-cursor.json")
            receipt = json.loads(path.read_text()) if path.exists() else None
        self.assertEqual(calls, [("hw-cursor", (), 30)])
        return problems, receipt

    def test_the_lane_fails_and_writes_nothing_without_the_flag(self):
        self.assertEqual(self.judge({"flag": None}),
                         (["TUNA_HW_CURSOR=1 did not reach the compositor"], None))

    def test_the_lane_keeps_the_receipt_and_fails_on_a_refused_plane_call(self):
        problems, receipt = self.judge({"flag": "1", "pid": 7, "threads": THREADS, "log": ""})
        self.assertEqual((problems, receipt["lifecycle"]), ([], "smartcard-unlock"))
        problems, _ = self.judge({"flag": "1", "pid": 7, "threads": THREADS, "log": REFUSAL})
        self.assertIn(REFUSAL, problems[0])

    def test_the_layer_and_the_lane_agree(self):
        layer = (ROOT / "packaging/marlin/vm-lane/Containerfile.smartcard-hw-cursor").read_text()
        self.assertRegex(layer, r"(?m)^ARG BASE_IMAGE=localhost/marlin-tuna-vm:ci\nFROM \$\{BASE_IMAGE\}$")
        self.assertRegex(layer, r"(?m)^RUN printf 'TUNA_HW_CURSOR=1\\n' >> /usr/share/tuna-vm/environment\.conf$")
        self.assertIn("Revert by deleting this.", layer)
        self.assertIn("#1931", layer)
        self.assertIn("ADR 0015", layer)
        lane = self.LANE.read_text()
        call_text = 'hw_cursor_problems(agent, out, label="smartcard-unlock", require_flag=True)'
        self.assertIn(f"hw_cursor_failures = {call_text}", lane)
        call = lane.index(call_text)
        guard = lane.rindex("if not a.published", 0, call)
        self.assertIn('a.profile == "smartcard-unlock"', lane[guard:call])
        ci = (ROOT / ".github/workflows/ci.yml").read_text()
        self.assertRegex(
            ci,
            r'-f packaging/marlin/vm-lane/Containerfile\.smartcard \\\n'
            r'(?:\s+--build-arg [^\n]*\n)+'
            r'\s+-t localhost/marlin-tuna-vm:ci \.\n'
            r'\s+if \[\[ "\$MATRIX_PROFILE" == smartcard-unlock \]\]; then\n'
            r'\s+sudo podman build -f packaging/marlin/vm-lane/Containerfile\.smartcard-hw-cursor \\\n'
            r'\s+-t localhost/marlin-tuna-vm-smartcard-hw-cursor:ci \.\n'
            r'\s+sudo podman tag localhost/marlin-tuna-vm-smartcard-hw-cursor:ci localhost/marlin-tuna-vm:ci\n',
        )
        self.assertEqual(ci.count("Containerfile.smartcard-hw-cursor"), 1)


class CoreAppsLegTest(unittest.TestCase):
    """The flag-on check of marlin-vm's native Core legs (#1931): scripts/tuna-vm-lane
    reuses tuna-vm-lifecycle's `hw-cursor` action with label=core-apps-<leg> and
    require_flag=True and fails V-DISPLAY-MANAGER (and thus core-apps-leg.json)
    unless TUNA_HW_CURSOR=1 reached the compositor."""

    LANE = ROOT / "scripts/tuna-vm-lane"

    @classmethod
    def lane_module(cls):
        loader = importlib.machinery.SourceFileLoader("tuna_vm_lane_core_apps_hw_cursor", str(cls.LANE))
        spec = importlib.util.spec_from_loader(loader.name, loader)
        module = importlib.util.module_from_spec(spec)
        loader.exec_module(module)
        return module

    def judge(self, sample, error=None, leg="basic"):
        lane = self.lane_module()
        calls = []

        class Agent:
            def run(self, action, *arguments, timeout=30):
                calls.append((action, arguments, timeout))
                if error is not None:
                    raise error
                return sample

        with tempfile.TemporaryDirectory() as out:
            problems = lane.hw_cursor_problems(Agent(), out, label=f"core-apps-{leg}", require_flag=True)
            path = Path(out, "hw-cursor.json")
            receipt = json.loads(path.read_text()) if path.exists() else None
        self.assertEqual(calls, [("hw-cursor", (), 30)])
        return problems, receipt

    def test_the_lane_fails_and_writes_nothing_without_the_flag(self):
        for sample in ({"flag": None}, {"flag": "0"}):
            with self.subTest(sample=sample):
                problems, receipt = self.judge(sample)
                self.assertEqual(problems, ["TUNA_HW_CURSOR=1 did not reach the compositor"])
                self.assertIsNone(receipt)

    def test_the_lane_keeps_the_receipt_and_passes_a_clean_session_without_a_plane(self):
        import core_apps_legs
        for leg in core_apps_legs.LEGS:
            with self.subTest(leg=leg):
                problems, receipt = self.judge({"flag": "1", "pid": 7, "threads": THREADS, "log": ""}, leg=leg)
                self.assertEqual(problems, [])
                self.assertEqual(receipt, {"lifecycle": f"core-apps-{leg}", "pid": 7,
                                           "flag": "TUNA_HW_CURSOR=1", "thread": "tuna-input", "problems": []})

    def test_the_lane_fails_without_the_thread_or_on_a_refused_plane_call(self):
        problems, receipt = self.judge({"flag": "1", "pid": 7, "threads": ["tuna-compositor"], "log": ""})
        self.assertEqual(len(problems), 1)
        self.assertTrue(problems[0].startswith("TUNA_HW_CURSOR=1 did not reach the compositor: "), problems)
        self.assertIn("tuna-input", problems[0])
        self.assertEqual(receipt["lifecycle"], "core-apps-basic")
        self.assertEqual(len(receipt["problems"]), 1)
        problems, _ = self.judge({"flag": "1", "pid": 7, "threads": THREADS, "log": REFUSAL})
        self.assertIn(REFUSAL, problems[0])

    def test_a_probe_that_cannot_read_the_compositor_fails(self):
        problems, receipt = self.judge(None, error=RuntimeError("guest exploded"))
        self.assertEqual(len(problems), 1)
        self.assertIn("guest exploded", problems[0])
        self.assertIsNone(receipt)

    def test_the_layer_and_the_lane_agree(self):
        layer = (ROOT / "packaging/marlin/vm-lane/Containerfile.core-apps").read_text()
        self.assertRegex(layer, r"(?m)^ARG BASE_IMAGE=localhost/marlin-tuna-vm:ci\nFROM \$\{BASE_IMAGE\}$")
        self.assertRegex(layer, r"(?m)^RUN printf 'TUNA_HW_CURSOR=1\\n' >> /usr/share/tuna-vm/environment\.conf$")
        self.assertIn("Revert by deleting this.", layer)
        self.assertIn("#1931", layer)
        self.assertIn("ADR 0015", layer)
        lane = self.LANE.read_text()
        call_text = 'hw_cursor_problems(agent, out, label=f"core-apps-{a.core_leg}", require_flag=True)'
        self.assertIn(f"hw_cursor_failures = {call_text}", lane)
        call = lane.index(call_text)
        guard = lane.rindex("if not a.published", 0, call)
        self.assertIn('a.profile == "core-apps"', lane[guard:call])
        self.assertIn('record("V-DISPLAY-MANAGER", manager_ready and not hw_cursor_failures,', lane)
        ci = (ROOT / ".github/workflows/ci.yml").read_text()
        self.assertRegex(
            ci,
            r'core-apps-image:[\s\S]*?'
            r'sudo podman build -f packaging/marlin/vm-lane/Containerfile\.core-apps \\\n'
            r'\s+--build-arg CORE_APPS=1 --build-arg "CORE_APPS_SOURCE_COMMIT=\$GITHUB_SHA" \\\n'
            r'\s+-t localhost/marlin-tuna-vm-core-apps:ci \.\n'
            r'\s+sudo podman tag localhost/marlin-tuna-vm-core-apps:ci localhost/marlin-tuna-vm:ci',
        )
        self.assertEqual(ci.count("Containerfile.core-apps"), 1)


class HotplugStormTest(unittest.TestCase):
    """The hotplug storm's second run, with the flag."""

    CI = (ROOT / ".github/workflows/ci.yml").read_text()
    STRESS = (ROOT / "scripts/tuna-hotplug-stress").read_text()

    def test_the_gate_needs_a_plane_in_use_and_a_live_session(self):
        self.assertEqual(dict(hw.PASSES)["tuna-hotplug-stress"], (hw.GATE, "H-LIVE"))

    def test_the_hotplug_job_runs_the_storm_again_with_the_flag(self):
        job = self.CI[self.CI.index("\n  hotplug:\n"):self.CI.index("\n  desktop-proofs:\n")]
        self.assertRegex(job, r'if: \$\{\{ !cancelled\(\) \}\}\n        env:\n          TUNA_HW_CURSOR: "1"\n'
                              r"        run: scripts/tuna-hotplug-stress --rounds 4 "
                              r"--out hotplug-artifacts/stress-hw-cursor\n")

    def test_combine_takes_the_passes_in_order_and_the_ledger_only_the_one_gate(self):
        call = self.CI[self.CI.index("drm_hw_cursor.py combine "):]
        paths = call[:call.index("- env:")].split()[3:]
        self.assertEqual(len(paths), len(hw.PASSES))
        self.assertEqual(paths[2], "ledger-in/hotplug/stress-hw-cursor/assertions.txt")
        self.assertEqual([name for name, _ in hw.PASSES][2], "tuna-hotplug-stress")
        self.assertNotIn("--assertions ledger-in/hotplug/stress-hw-cursor", self.CI)

    def test_only_the_flag_on_storm_has_cursor_planes_and_the_gate(self):
        self.assertIn("hw_cursor = drm_hw_cursor.flag_on(os.environ)\n", self.STRESS)
        self.assertIn("Vkms(cursor_planes=hw_cursor)", self.STRESS)
        # The plane is checked once every output has been unplugged and
        # replugged, and before the tablet proof's pointer is placed.
        gate = self.STRESS.index("        if hw_cursor:\n            try:\n                "
                                 "assertions[drm_hw_cursor.GATE]")
        self.assertLess(self.STRESS.index('check(f"{label}: replugged"'), gate)
        self.assertLess(gate, self.STRESS.index('counts["all_unplugs"] += 1'))
        self.assertIn("drm_hw_cursor.problems(drm_hw_cursor.thread_names(compositor.pid), state(),", self.STRESS)
        self.assertIn("drm_hw_cursor.refusals(text)", self.STRESS)


class HotplugStormRuntimeDirTest(unittest.TestCase):
    """A unix socket path holds 107 bytes, and the compositor exits when its
    control socket, in XDG_RUNTIME_DIR, does not fit: the storm's runtime
    directory must not grow with --out."""

    def test_the_sockets_fit_under_a_deep_out_and_the_directory_is_removed(self):
        stress = runpy.run_path(str(ROOT / "scripts/tuna-hotplug-stress"))
        made, bound = [], []
        real_mkdtemp = tempfile.mkdtemp

        def mkdtemp(*args, **kwargs):
            made.append(Path(real_mkdtemp(*args, **kwargs)))
            return str(made[-1])

        class NoHardware:
            """Stops the run where it would first need vkms, after binding
            the compositor's control socket."""

            def __init__(self, **_):
                self.names = []

            def create(self):
                for runtime in made:
                    with socket.socket(socket.AF_UNIX) as listener:
                        listener.bind(str(runtime / f"tuna-{stress['SOCKET']}.control"))
                        bound.append(runtime)
                raise RuntimeError("no vkms here")

            def destroy(self):
                pass

        commands = types.SimpleNamespace(
            run=lambda *a, **k: types.SimpleNamespace(returncode=1),
            check_output=lambda *a, **k: "x\n")
        with tempfile.TemporaryDirectory() as directory:
            out = Path(directory, "d" * 100, "stress-hw-cursor")
            with mock.patch.dict(stress["run"].__globals__, {"subprocess": commands, "Vkms": NoHardware}), \
                    mock.patch("tempfile.mkdtemp", mkdtemp), contextlib.redirect_stdout(io.StringIO()), \
                    self.assertRaises((SystemExit, RuntimeError)):
                stress["run"](argparse.Namespace(out=str(out), rounds=1, heaptrack=False))
        self.assertEqual(len(bound), 1, "no runtime directory outside --out")
        self.assertFalse(bound[0].exists(), "the runtime directory is left behind")


class SmokeWiringTest(unittest.TestCase):
    """tuna-drm-smoke's two passes of the pointer and hot-corner sessions."""

    SMOKE = (ROOT / "scripts/tuna-drm-smoke").read_text()

    def between(self, start, end):
        begin = self.SMOKE.index(start)
        return self.SMOKE[begin:self.SMOKE.index(end, begin)]

    def test_every_flag_on_session_fails_on_a_refused_plane(self):
        pointer = self.between('for pointer_hw in "" 1; do', "\ndone\nASSERTIONS=")
        self.assertIn('hw_cursor_refusals D-POINTER-SETTINGS "$POINTER_LOG"', pointer)
        corners = self.between("\ncorner_hw=1\n", 'corner_hw=""')
        for gate in ("D-HOT-CORNER", "D-HOT-CORNER-RTL"):
            refusals = corners.index(f'hw_cursor_refusals {gate} "$CORNER_LOG"')
            self.assertLess(refusals, corners.index(f"pass {gate} "))

    def test_the_second_pass_overwrites_none_of_the_firsts_evidence(self):
        """What both passes write is named after the pass's directory."""
        shared = {  # pipes, and the XDG directories: not evidence
            "pointer-emulator.fifo", "corner-emulator.fifo", "state", "state-corner", "data",
            "seatd.log",  # only read
        }
        for body in (self.between('for pointer_hw in "" 1; do', "\ndone\nASSERTIONS="),
                     self.between("\ncorner_run() {", "\n}\n")):
            fixed = set(re.findall(r"\$ARTIFACTS/([A-Za-z0-9_.-]+)", body))
            self.assertEqual(fixed - shared - {"hw-cursor"}, set())
        corners = self.between("\ncorner_hw=1\n", 'corner_hw=""')
        for name in ('corner_out="$ARTIFACTS/hw-cursor"', 'CORNER_LOG="$corner_out/',
                     'CORNER_CLIENT_LOG="$corner_out/'):
            self.assertIn(name, corners)


if __name__ == "__main__":
    unittest.main()
