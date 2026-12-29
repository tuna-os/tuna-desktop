#!/usr/bin/env python3
"""Exercise native DRM setup and pointer restart lifecycle contracts.

Command doubles cover setup and compositor-launch descriptor ownership without
package installation, root access, kernel changes, or a running compositor.
These tests do not substitute for the native DRM smoke lane.
"""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
INSTALLER = ROOT / "scripts/ci-install-vkms"
SMOKE = ROOT / "scripts/tuna-drm-smoke"
COLORD_HELPER = ROOT / "scripts/lib/colord-startup.sh"

# Each call is recorded before execution. Unexpected commands/arguments fail
# closed, including any attempt to run a real apt-get, modprobe, or cargo.
DOUBLE = r'''#!/usr/bin/python3
import json
import os
from pathlib import Path
import sys

name = Path(sys.argv[0]).name
args = sys.argv[1:]
with open(os.environ["CALLS"], "a") as stream:
    stream.write(json.dumps([name, *args]) + "\n")
kernel = os.environ["KERNEL"]
present = Path(os.environ["PRESENT"])
if name == "uname":
    assert args == ["-r"], args
    print(kernel)
elif name == "modinfo":
    assert args in (["-k", kernel, "vkms"],
                    ["-k", kernel, "-F", "filename", "vkms"]), args
    if not present.exists():
        raise SystemExit(1)
    print(f"/lib/modules/{kernel}/kernel/drivers/gpu/drm/vkms/vkms.ko.zst")
elif name == "apt-cache":
    assert len(args) == 2 and args[0] == "policy", args
    assert os.environ["LC_ALL"] == "C"
    if os.environ.get("POLICY_FAIL") == "1":
        raise SystemExit(100)
    package = args[1]
    candidate = json.loads(os.environ["CANDIDATES"]).get(package)
    if candidate is not None:
        print(f"{package}:\n  Installed: (none)\n  Candidate: {candidate}")
elif name == "sudo":
    assert args[0] in ("apt-get", "modprobe"), args
    os.execvp(args[0], args)
elif name == "apt-get":
    assert args[:-1] == ["-o", "Acquire::Retries=3", "-o", "Acquire::http::Timeout=20",
                        "-o", "Acquire::https::Timeout=20", "install", "-y"], args
    assert args[-1] in (f"linux-modules-extra-{kernel}", f"linux-modules-{kernel}"), args
    if os.environ.get("INSTALL_FAIL") == "1":
        raise SystemExit(100)
    if args[-1] == os.environ.get("PROVIDER"):
        present.touch()
elif name == "modprobe":
    assert args == ["vkms", "enable_overlay=1"], args
    if os.environ.get("MODPROBE_FAIL") == "1":
        print("modprobe: simulated kernel rejection", file=sys.stderr)
        raise SystemExit(1)
elif name == "readlink":
    # Even successful module loading cannot pass the smoke test without a
    # matching real device. Keep this test independent of the host's sysfs.
    assert args[0] == "-f", args
    print("/sys/devices/not-a-vkms-device")
else:
    raise SystemExit(f"unexpected command {name}: {args}")
'''


class VkmsSetup(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.bin = self.root / "bin"
        self.bin.mkdir()
        for name in ("uname", "modinfo", "apt-cache", "sudo", "apt-get",
                     "modprobe", "readlink", "cargo"):
            path = self.bin / name
            path.write_text(DOUBLE)
            path.chmod(0o755)
        self.log = self.root / "calls.jsonl"
        self.present = self.root / "vkms-present"
        self.kernel = "7.0.0-1017-azure"

    def run_setup(self, *, candidates=None, provider="", present=False,
                  kernel=None, smoke=False, **overrides):
        if present:
            self.present.touch()
        env = dict(os.environ, PATH=f"{self.bin}:/usr/bin:/bin",
                   CALLS=str(self.log), PRESENT=str(self.present),
                   KERNEL=kernel or self.kernel,
                   CANDIDATES=json.dumps(candidates or {}), PROVIDER=provider,
                   LC_ALL="not-the-C-locale")
        env.update(overrides)
        command = ["/bin/sh", str(INSTALLER)]
        if smoke:
            command = ["/bin/sh", "-ec", '"$1" && "$2" --artifacts "$3"',
                       "sh", str(INSTALLER), str(SMOKE), str(self.root / "artifacts")]
        self.result = subprocess.run(command, env=env, capture_output=True,
                                     text=True, timeout=10)
        self.calls = [json.loads(line) for line in self.log.read_text().splitlines()]
        return self.result

    def installed(self):
        return [call[-1] for call in self.calls if call[0] == "apt-get"]

    def test_present_vkms_needs_no_package_candidate_or_install(self):
        result = self.run_setup(present=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.installed(), [])
        self.assertNotIn("apt-cache", [call[0] for call in self.calls])
        self.assertIn(f"/lib/modules/{self.kernel}/", result.stdout)

    def test_old_kernel_installs_the_matching_extra_package(self):
        kernel = "6.17.0-1022-azure"
        package = f"linux-modules-extra-{kernel}"
        result = self.run_setup(kernel=kernel, candidates={package: "6.17.0-1022.22"},
                                provider=package)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.installed(), [package])
        self.assertIn(f"/lib/modules/{kernel}/", result.stdout)

    def test_new_kernel_can_install_regular_modules_without_an_extra_candidate(self):
        package = f"linux-modules-{self.kernel}"
        result = self.run_setup(candidates={package: "7.0.0-1017.17~24.04.1"},
                                provider=package)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.installed(), [package])

    def test_none_candidate_is_not_installed(self):
        extra = f"linux-modules-extra-{self.kernel}"
        package = f"linux-modules-{self.kernel}"
        result = self.run_setup(candidates={extra: "(none)", package: "7.0"},
                                provider=package)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.installed(), [package])

    def test_no_candidates_is_fatal(self):
        result = self.run_setup()
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(self.installed(), [])
        self.assertIn(f"vkms is unavailable for running kernel {self.kernel}", result.stderr)

    def test_only_none_candidates_is_fatal(self):
        result = self.run_setup(candidates={f"linux-modules-extra-{self.kernel}": "(none)",
                                           f"linux-modules-{self.kernel}": "(none)"})
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(self.installed(), [])

    def test_other_kernel_candidate_cannot_satisfy_running_kernel(self):
        result = self.run_setup(candidates={"linux-modules-extra-6.17.0-1022-azure": "6.17"})
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(self.installed(), [])

    def test_policy_failure_is_fatal_without_install(self):
        result = self.run_setup(POLICY_FAIL="1")
        self.assertEqual(result.returncode, 100)
        self.assertEqual(self.installed(), [])

    def test_install_failure_is_fatal_even_when_another_candidate_exists(self):
        extra = f"linux-modules-extra-{self.kernel}"
        package = f"linux-modules-{self.kernel}"
        result = self.run_setup(candidates={extra: "7.0", package: "7.0"},
                                provider=package, INSTALL_FAIL="1")
        self.assertEqual(result.returncode, 100)
        self.assertEqual(self.installed(), [extra])

    def test_successful_install_without_vkms_is_fatal(self):
        package = f"linux-modules-extra-{self.kernel}"
        result = self.run_setup(candidates={package: "7.0"})
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(self.installed(), [package])
        self.assertIn("vkms is unavailable", result.stderr)

    def test_regular_package_can_supply_vkms_if_extra_does_not(self):
        extra = f"linux-modules-extra-{self.kernel}"
        package = f"linux-modules-{self.kernel}"
        result = self.run_setup(candidates={extra: "7.0", package: "7.0"}, provider=package)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.installed(), [extra, package])

    def test_present_module_does_not_mask_modprobe_failure(self):
        result = self.run_setup(present=True, smoke=True, MODPROBE_FAIL="1")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("modprobe: simulated kernel rejection", result.stderr)
        self.assertNotIn("cargo", [call[0] for call in self.calls])
        self.assertEqual((self.root / "artifacts/assertions.txt").read_text(), "")

    def test_installed_module_does_not_mask_modprobe_failure(self):
        package = f"linux-modules-extra-{self.kernel}"
        result = self.run_setup(candidates={package: "7.0"}, provider=package,
                                smoke=True, MODPROBE_FAIL="1")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("modprobe: simulated kernel rejection", result.stderr)
        self.assertEqual(self.installed(), [package])
        self.assertNotIn("cargo", [call[0] for call in self.calls])

    def test_successful_modprobe_without_vkms_device_is_fatal(self):
        result = self.run_setup(present=True, smoke=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("no vkms card appeared", result.stderr)
        self.assertNotIn("cargo", [call[0] for call in self.calls])
        self.assertEqual((self.root / "artifacts/assertions.txt").read_text(), "")



class ColordReadiness(unittest.TestCase):
    def run_readiness(self, ready, exited=False):
        source = SMOKE.read_text()
        begin = source.index("end=$(($(date +%s) + 30))", source.index('COLORD_BIN=""'))
        loop = source[begin:source.index("\nCOLOR_LOG=", begin)]
        with tempfile.TemporaryDirectory() as directory:
            script = r'''
set -eu
ARTIFACTS="$1"
READY="$2"
. "$4"
COLORD_RECEIPT="$ARTIFACTS/colord-startup.txt"
COLORD_REAPED=0
if [ "$3" = 1 ]; then
    # The wrapper really exited: reaping it once is bounded.
    /bin/sh -c 'exit 42' &
    COLORD_PID=$!
    until colord_wrapper_exited; do /bin/sleep 0.02; done
else
    COLORD_PID=1
    wait() { echo "unbounded launcher wait" >&2; exit 89; }
fi
cd_call() { return "$READY"; }
kill() { echo "unprivileged launcher probe" >&2; exit 88; }
sleep() { :; }
date() {
    if [ -f "$ARTIFACTS/clock" ]; then echo 1031
    else : >"$ARTIFACTS/clock"; echo 1000; fi
}
fail() { printf '%s: %s\n' "$1" "$2"; exit 97; }
colord_failure_receipt() { echo failure-receipt >>"$COLORD_RECEIPT"; }
''' + loop
            result = subprocess.run(["/bin/sh", "-c", script, "colord-readiness", directory, str(ready),
                                     "1" if exited else "0", str(COLORD_HELPER)],
                                    text=True, capture_output=True, timeout=5)
            receipt = Path(directory) / "colord-startup.txt"
            return result, receipt.read_text() if receipt.exists() else ""

    def test_ready_service_does_not_probe_or_wait_for_privileged_launcher(self):
        result, receipt = self.run_readiness(0)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertEqual(receipt, "")

    def test_unready_service_fails_at_original_deadline_without_wait(self):
        result, receipt = self.run_readiness(1)
        self.assertEqual(result.returncode, 97, result.stdout + result.stderr)
        self.assertIn("D-COLORD: colord never served the private system bus", result.stdout)
        self.assertEqual(result.stderr, "")
        self.assertEqual(receipt, "failure-receipt\n")

    def test_exited_wrapper_fails_with_its_reaped_status_and_receipt(self):
        result, receipt = self.run_readiness(1, exited=True)
        self.assertEqual(result.returncode, 97, result.stdout + result.stderr)
        self.assertIn("D-COLORD: colord wrapper exited with status 42", result.stdout)
        self.assertEqual(result.stderr, "")
        self.assertEqual(receipt, "wrapper_status=42\nfailure-receipt\n")


class PointerRestart(unittest.TestCase):
    def test_pointer_session_does_not_inherit_the_emulator_fifo_writer(self):
        source = SMOKE.read_text()
        body = source.split("\nstart_pointer_session() {\n", 1)[1].split("\n}\n", 1)[0]
        launch = "start_pointer_session() {\n" + body + "\n}\n"
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            compositor = root / "target/debug/tuna-compositor"
            compositor.parent.mkdir(parents=True)
            compositor.write_text(r'''#!/usr/bin/python3
import errno
import json
import os

closed = False
try:
    os.fstat(7)
except OSError as error:
    if error.errno != errno.EBADF:
        raise
    closed = True
with open(os.environ["RECEIPTS"], "a") as stream:
    stream.write(json.dumps({"writer_closed": closed}) + "\n")
''')
            compositor.chmod(0o755)
            receipts = root / "receipts.jsonl"
            env = dict(os.environ, ROOT=str(root), ARTIFACTS=str(root),
                       RUNTIME=str(root / "runtime"), CARD="/dev/not-a-real-card",
                       CSTATE=str(root / "state.json"), POINTER_LOG=str(root / "compositor.log"),
                       RECEIPTS=str(receipts))
            # Exercise the real launcher both before and after opening FD 7.
            # Retaining that descriptor in the restarted process prevents the
            # root emulator from seeing EOF during normal or failure cleanup.
            result = subprocess.run(
                ["/bin/sh", "-ec", launch + r'''
state() { return 0; }
fail() { exit 1; }
start_pointer_session
wait "$COMP_PID"
exec 7>"$ARTIFACTS/emulator-writer"
start_pointer_session
wait "$COMP_PID"
exec 7>&-
'''], env=env, capture_output=True, text=True, timeout=5)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual([json.loads(line) for line in receipts.read_text().splitlines()],
                             [{"writer_closed": True}, {"writer_closed": True}])

    def test_coldplug_devices_arrive_through_the_draining_libinput_source(self):
        # udev_assign_seat queues a device-added event for every device
        # already present without making libinput's fd readable. The
        # draining source (crates/compositor/src/drm/input_drain.rs) hands
        # those over on the loop's first dispatch, through the same
        # callback as ordinary input, so they get their settings as a
        # hotplugged device does. A second reader of the context's queue
        # here would consume events the drain is meant to deliver.
        drm = (ROOT / "crates/compositor/src/drm.rs").read_text()
        constructor = drm.split("pub fn new()", 1)[1].split("\n    /// Apply a layout", 1)[0]
        self.assertLess(constructor.index(".udev_assign_seat("),
                        constructor.index("input_drain::Draining::new("))
        self.assertIn("input_drain::LibinputSource::new(libinput.clone())", constructor)
        self.assertNotIn("libinput_next_event_type(", constructor)
        self.assertNotIn("backend.libinput.next()", constructor)

    def test_restart_still_requires_retained_devices_with_applied_settings(self):
        source = SMOKE.read_text()
        restart = source.split("# Restart: a new native session", 1)[1].split(
            'pass D-POINTER-SETTINGS "a restarted native session', 1)[0]
        self.assertIn('kill -TERM "$COMP_PID"', restart)
        self.assertIn('wait "$COMP_PID"', restart)
        self.assertIn("start_pointer_session\npointer_applied 20 ||", restart)
        self.assertIn('fail D-POINTER-SETTINGS "after a restart', restart)
        # Motion or a replug would wake the fd and mask coldplug starvation.
        self.assertNotIn("pemu ", restart)



class NativePointerMotion(unittest.TestCase):
    def test_native_callback_does_not_rewind_the_pending_motion_accumulator(self):
        runtime = (ROOT / "crates/compositor/src/runtime.rs").read_text()
        callback = runtime.split(
            ".insert_source(sources.input, |event, _, rt: &mut Runtime| {", 1)[1].split(
                ".map_err(|e| RuntimeError::Loop(e.to_string()))?;", 1)[0]
        # Every libinput callback runs before the frame may deliver motion to
        # the manager. A later delta must start at DRM's accumulated position,
        # not the stale manager position. Once drained, manager constraints win.
        # The callback hands the position to one helper (#1931) ...
        self.assertEqual(callback.count("rt.sync_drm_pointer()"), 1)
        self.assertIn("rt.sync_drm_pointer()", callback)
        self.assertNotIn("drm.set_pointer(", callback)
        # ... which only rewrites it once the queued motion has drained.
        helper = runtime.split("fn sync_drm_pointer(&mut self) {", 1)[1].split(
            "\n    }\n", 1)[0]
        self.assertEqual(helper.count("drm.set_pointer("), 1)
        self.assertRegex(
            helper,
            r"let motion_pending = self\.motion_queue\.pending\(\);\s*"
            r"let pos = self\.manager\.pointer_pos\(\);\s*"
            r"if let Backend::Drm\(drm\) = &mut self\.backend \{\s*"
            r"drm\.set_pointer_constrained\(constrained\);\s*"
            r"if !motion_pending \{\s*"
            r"drm\.set_pointer\(pos\);\s*\}\s*\}")
        tick = runtime.split("fn tick(", 1)[1]
        self.assertIn("self.sync_drm_pointer();", tick)
        self.assertEqual(runtime.count("drm.set_pointer("), 1)

    def test_hotcorner_parking_keeps_exact_motion_and_state_assertion(self):
        corner = SMOKE.read_text().split("\ncorner_run() {\n", 1)[1].split(
            "\n}\n", 1)[0]
        parking = corner.split("# Park at (60, 60)", 1)[1].split('quiet "parking"', 1)[0]
        self.assertIn(
            "cm 0 400 1 0; cm 400 0 1 0; cm -3000 0 1 0; "
            "cm 60 0 1 0; cm 0 -3000 1 0; cm 0 60 1 0", parking)
        self.assertIn('at 60 60 || fail "$phase"', parking)
        self.assertIn('state ".pointer_position == [$x, $2]" 5', corner)
        self.assertNotIn("sleep", parking)

    def test_rtl_return_accounts_for_pressure_clamping_to_the_top_edge(self):
        corner = SMOKE.read_text().split("\ncorner_run() {\n", 1)[1].split(
            "\n}\n", 1)[0]
        marker = "# No barrier at the top-left:"
        opposite_corner = marker + corner.split(marker, 1)[1].split("\n    fi", 1)[0]
        # Execute the real shell route with flat, mirrored relative-motion
        # doubles and output-edge clamping. This tests fixture arithmetic,
        # not libinput delivery or the native pressure implementation.
        result = subprocess.run(
            ["/bin/sh", "-ec", r'''
W=819
H=614
SIGN=-1
px=$((W - 1 - 60))
py=60
phase=D-HOT-CORNER-RTL
cm() {
    index=0
    while [ "$index" -lt "$3" ]; do
        px=$((px + SIGN * $1))
        py=$((py + $2))
        if [ "$px" -lt 0 ]; then px=0; elif [ "$px" -ge "$W" ]; then px=$((W - 1)); fi
        if [ "$py" -lt 0 ]; then py=0; elif [ "$py" -ge "$H" ]; then py=$((H - 1)); fi
        index=$((index + 1))
    done
}
at() { [ "$px" -eq "$((W - 1 - $1))" ] && [ "$py" -eq "$2" ]; }
quiet() { :; }
fail() { printf '%s\n' "$*" >&2; exit 1; }
''' + opposite_corner + "\nprintf '%s %s\\n' \"$px\" \"$py\"\n"],
            capture_output=True, text=True, timeout=5)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "758 60\n")


if __name__ == "__main__":
    unittest.main()
