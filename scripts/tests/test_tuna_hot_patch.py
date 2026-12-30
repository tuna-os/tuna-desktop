#!/usr/bin/env python3
"""Unit tests for scripts/tuna-hot-patch with stubbed host commands on PATH."""
import importlib.machinery
import importlib.util
import json
import os
import pwd
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts" / "tuna-hot-patch"

_loader = importlib.machinery.SourceFileLoader("tuna_hot_patch", str(SCRIPT))
_spec = importlib.util.spec_from_loader(_loader.name, _loader)
hot_patch = importlib.util.module_from_spec(_spec)
_loader.exec_module(hot_patch)

STUB = f"#!{sys.executable}\n" + r'''import json, os, sys
name = os.path.basename(sys.argv[0])
args = sys.argv[1:]
if name == "sudo":
    os.execvp(args[0], args)
with open(os.environ["CALLS"], "a", encoding="utf-8") as fh:
    fh.write(json.dumps([name, args]) + "\n")
if name == "findmnt":
    ro = os.environ.get("STUB_USR_RO", "0") == "1"
    print("ro,relatime" if ro else "rw,relatime")
    sys.exit(0)
if name == "cargo" and args[:1] == ["metadata"]:
    manifest = args[args.index("--manifest-path") + 1]
    key = "STUB_RUNA_METADATA" if manifest.endswith("/runa/Cargo.toml") else "STUB_METADATA"
    print(os.environ.get(key, ""))
    sys.exit(int(os.environ.get("STUB_METADATA_RC", "0")))
if name == "pkill":
    sys.exit(int(os.environ.get("PKILL_RC", "0")))
sys.exit(0)
'''


def mutating_calls(calls):
    """Drop the read-only probes, which run even in --dry-run mode."""
    return [[name, args] for name, args in calls if name != "findmnt" and args[:1] != ["metadata"]]


def build_target_dirs(calls):
    return [args[args.index("--target-dir") + 1] for name, args in calls if name == "cargo" and args[0] == "build"]


def install_sources(calls):
    return [args[1] for name, args in calls if name == "install"]


def expected_sources(root_dir, runa_dir):
    names = ("tuna-compositor", "tuna-session", "tuna-shell-gtk", "tuna-extensions")
    return [f"{root_dir}/debug/{name}" for name in names] + [f"{runa_dir}/debug/runa-tuna"]


class TunaHotPatchTests(unittest.TestCase):
    def current_user(self):
        return pwd.getpwuid(os.getuid()).pw_name

    def run_hot_patch(self, *args, usr_ro=False, pkill_rc=0, include_sudo=True, extra_env=None):
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            bin_dir = tmp_path / "bin"
            bin_dir.mkdir()
            tools = ["findmnt", "bootc", "cargo", "install", "glib-compile-schemas", "pkill"]
            if include_sudo:
                tools.append("sudo")
            for name in tools:
                stub_path = bin_dir / name
                stub_path.write_text(STUB, encoding="utf-8")
                stub_path.chmod(0o755)
            calls_file = tmp_path / "calls.jsonl"
            calls_file.touch()
            env = {
                k: v
                for k, v in os.environ.items()
                if k not in ("SUDO_USER", "SUDO_UID", "SUDO_GID", "TUNA_TARGET_DIR", "CARGO_TARGET_DIR")
            }
            env.update(
                PATH=f"{bin_dir}:{os.environ.get('PATH', '')}",
                CALLS=str(calls_file),
                STUB_USR_RO="1" if usr_ro else "0",
                PKILL_RC=str(pkill_rc),
            )
            env.update(extra_env or {})
            result = subprocess.run(
                [sys.executable, str(SCRIPT), *args],
                env=env,
                capture_output=True,
                text=True,
                timeout=30,
            )
            calls = [json.loads(line) for line in calls_file.read_text(encoding="utf-8").splitlines() if line]
            return result, calls

    def test_default_components_read_only_usr_runs_overlay_and_warns_relogin(self):
        result, calls = self.run_hot_patch(usr_ro=True)
        self.assertEqual(result.returncode, 0, result.stderr)

        names = [name for name, _ in calls]
        self.assertIn("bootc", names)
        self.assertIn("cargo", names)
        self.assertIn("install", names)
        self.assertIn("glib-compile-schemas", names)
        self.assertIn("pkill", names)

        bootc_calls = [args for name, args in calls if name == "bootc"]
        self.assertEqual(bootc_calls, [["usr-overlay"]])

        cargo_calls = [args for name, args in calls if name == "cargo" and args[0] == "build"]
        self.assertEqual(len(cargo_calls), 2)
        self.assertEqual(cargo_calls[0][:2], ["build", "--manifest-path"])
        self.assertIn("-p", cargo_calls[0])
        self.assertIn("tuna-compositor", cargo_calls[0])
        self.assertNotIn("tuna-shell-gtk", cargo_calls[0])
        self.assertIn(str(ROOT / "runa" / "Cargo.toml"), cargo_calls[1])

        install_targets = [args[-1] for name, args in calls if name == "install"]
        self.assertIn("/usr/bin/tuna-compositor", install_targets)
        self.assertIn("/usr/bin/tuna-session", install_targets)
        self.assertIn("/usr/bin/runa-tuna", install_targets)
        self.assertNotIn("/usr/bin/tuna-shell-gtk", install_targets)
        self.assertIn("/usr/share/glib-2.0/schemas/org.tuna.shell.gschema.xml", install_targets)
        self.assertIn("/usr/share/glib-2.0/schemas/org.tuna.dictation.gschema.xml", install_targets)

        bootc_idx = names.index("bootc")
        first_install_idx = names.index("install")
        last_install_idx = len(names) - 1 - names[::-1].index("install")
        compile_idx = names.index("glib-compile-schemas")
        self.assertLess(bootc_idx, first_install_idx)
        self.assertLess(last_install_idx, compile_idx)
        compile_calls = [args for name, args in calls if name == "glib-compile-schemas"]
        self.assertEqual(compile_calls, [["/usr/share/glib-2.0/schemas"]])

        pkill_calls = [args for name, args in calls if name == "pkill"]
        self.assertEqual(pkill_calls, [["-u", self.current_user(), "-x", "runa-tuna"]])
        self.assertIn("five shell restarts", result.stdout)
        self.assertIn("nested session", result.stdout)
        self.assertIn("logout/re-login is required", result.stdout)

    def test_writable_usr_skips_bootc_usr_overlay(self):
        result, calls = self.run_hot_patch(usr_ro=False)
        self.assertEqual(result.returncode, 0, result.stderr)
        names = [name for name, _ in calls]
        self.assertNotIn("bootc", names)
        self.assertIn("install", names)
        self.assertIn("glib-compile-schemas", names)
        self.assertIn("pkill", names)

    def test_shell_gtk_only_skips_compositor_and_schemas(self):
        result, calls = self.run_hot_patch("shell-gtk", usr_ro=False)
        self.assertEqual(result.returncode, 0, result.stderr)
        cargo_calls = [args for name, args in calls if name == "cargo" and args[0] == "build"]
        self.assertEqual(len(cargo_calls), 1)
        self.assertIn("tuna-shell-gtk", cargo_calls[0])
        self.assertNotIn("tuna-compositor", cargo_calls[0])

        install_targets = [args[-1] for name, args in calls if name == "install"]
        self.assertEqual(install_targets, ["/usr/bin/tuna-shell-gtk"])
        self.assertFalse(any(name == "glib-compile-schemas" for name, _ in calls))
        pkill_calls = [args for name, args in calls if name == "pkill"]
        self.assertEqual(pkill_calls, [["-u", self.current_user(), "-x", "tuna-shell-gtk"]])
        self.assertIn("five shell restarts", result.stdout)
        self.assertIn("nested session", result.stdout)
        self.assertNotIn("logout/re-login is required", result.stdout)

    def test_extensions_only_installs_the_window_without_a_shell(self):
        result, calls = self.run_hot_patch("extensions", usr_ro=False)
        self.assertEqual(result.returncode, 0, result.stderr)
        cargo_calls = [args for name, args in calls if name == "cargo" and args[0] == "build"]
        self.assertEqual(len(cargo_calls), 1)
        self.assertIn("tuna-extensions-app", cargo_calls[0])
        self.assertNotIn("tuna-shell-gtk", cargo_calls[0])
        self.assertEqual([args[-1] for name, args in calls if name == "install"], ["/usr/bin/tuna-extensions"])
        self.assertNotIn("pkill", [name for name, _ in calls])

    def test_schemas_only_skips_cargo_and_pkill(self):
        result, calls = self.run_hot_patch("schemas", usr_ro=False)
        self.assertEqual(result.returncode, 0, result.stderr)
        names = [name for name, _ in calls]
        self.assertNotIn("cargo", names)
        self.assertNotIn("pkill", names)
        self.assertIn("glib-compile-schemas", names)
        install_targets = [args[-1] for name, args in calls if name == "install"]
        self.assertEqual(
            install_targets,
            [
                "/usr/share/glib-2.0/schemas/org.tuna.dictation.gschema.xml",
                "/usr/share/glib-2.0/schemas/org.tuna.shell.gschema.xml",
                "/usr/share/glib-2.0/schemas/org.tuna.speech.gschema.xml",
            ],
        )
        self.assertNotIn("logout/re-login is required", result.stdout)

    def test_runa_tuna_component(self):
        result, calls = self.run_hot_patch("runa-tuna", usr_ro=False)
        self.assertEqual(result.returncode, 0, result.stderr)
        cargo_calls = [args for name, args in calls if name == "cargo" and args[0] == "build"]
        self.assertEqual(len(cargo_calls), 1)
        self.assertIn(str(ROOT / "runa" / "Cargo.toml"), cargo_calls[0])
        install_calls = [args for name, args in calls if name == "install"]
        self.assertEqual(
            install_calls,
            [["-Dm0755", str(ROOT / "runa" / "target" / "debug" / "runa-tuna"), "/usr/bin/runa-tuna"]],
        )
        pkill_calls = [args for name, args in calls if name == "pkill"]
        self.assertEqual(pkill_calls, [["-u", self.current_user(), "-x", "runa-tuna"]])
        self.assertNotIn("logout/re-login is required", result.stdout)

        dry_result, dry_calls = self.run_hot_patch("--dry-run", "runa-tuna", usr_ro=False)
        self.assertEqual(dry_result.returncode, 0, dry_result.stderr)
        self.assertEqual(mutating_calls(dry_calls), [])
        self.assertIn(f"[dry-run] pkill -u {self.current_user()} -x runa-tuna", dry_result.stdout)

    BINARY_COMPONENTS = ("compositor", "shell-gtk", "runa-tuna", "extensions")

    def assert_target_dirs(self, root_dir, runa_dir, extra_env):
        result, calls = self.run_hot_patch(*self.BINARY_COMPONENTS, extra_env=extra_env)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(build_target_dirs(calls), [root_dir, runa_dir])
        self.assertEqual(install_sources(calls), expected_sources(root_dir, runa_dir))

    def test_cargo_target_dir_is_used_for_build_and_install(self):
        env = {"CARGO_TARGET_DIR": "/tmp/cargo-out"}
        self.assert_target_dirs("/tmp/cargo-out", "/tmp/cargo-out/runa", env)

        result, calls = self.run_hot_patch("--dry-run", *self.BINARY_COMPONENTS, extra_env=env)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(mutating_calls(calls), [])
        self.assertIn("--target-dir /tmp/cargo-out ", result.stdout)
        self.assertIn("--target-dir /tmp/cargo-out/runa", result.stdout)
        for source in expected_sources("/tmp/cargo-out", "/tmp/cargo-out/runa"):
            self.assertIn(f"{source} /usr/bin/", result.stdout)

    def test_tuna_target_dir_takes_precedence(self):
        self.assert_target_dirs(
            "/tmp/tuna-out",
            "/tmp/tuna-out/runa",
            {"TUNA_TARGET_DIR": "/tmp/tuna-out", "CARGO_TARGET_DIR": "/tmp/cargo-out"},
        )

    def test_cargo_metadata_target_directory_is_used(self):
        self.assert_target_dirs(
            "/tmp/meta-root",
            "/tmp/meta-runa",
            {
                "STUB_METADATA": json.dumps({"target_directory": "/tmp/meta-root"}),
                "STUB_RUNA_METADATA": json.dumps({"target_directory": "/tmp/meta-runa"}),
            },
        )
        shared = json.dumps({"target_directory": "/tmp/shared"})
        self.assert_target_dirs(
            "/tmp/shared", "/tmp/shared/runa", {"STUB_METADATA": shared, "STUB_RUNA_METADATA": shared}
        )

    def test_unusable_cargo_metadata_falls_back_to_repo_targets(self):
        valid = json.dumps({"target_directory": "/tmp/ignored"})
        for env in (
            {"STUB_METADATA": "not json", "STUB_RUNA_METADATA": "[]"},
            {"STUB_METADATA": valid, "STUB_RUNA_METADATA": valid, "STUB_METADATA_RC": "101"},
        ):
            with self.subTest(env=env):
                self.assert_target_dirs(str(ROOT / "target"), str(ROOT / "runa" / "target"), env)

    def test_component_flag_comma_separated_and_unknown_rejected(self):
        result, calls = self.run_hot_patch("--component", "shell-gtk,extensions,schemas", usr_ro=False)
        self.assertEqual(result.returncode, 0, result.stderr)
        install_targets = [args[-1] for name, args in calls if name == "install"]
        self.assertIn("/usr/bin/tuna-shell-gtk", install_targets)
        self.assertIn("/usr/bin/tuna-extensions", install_targets)
        self.assertIn("/usr/share/glib-2.0/schemas/org.tuna.shell.gschema.xml", install_targets)
        self.assertNotIn("/usr/bin/tuna-compositor", install_targets)

        bad_result, bad_calls = self.run_hot_patch("not-a-component")
        self.assertNotEqual(bad_result.returncode, 0)
        self.assertEqual(bad_calls, [])

    def test_dry_run_prints_every_step_without_mutating_calls(self):
        for usr_ro in (True, False):
            with self.subTest(usr_ro=usr_ro):
                result, calls = self.run_hot_patch("--dry-run", usr_ro=usr_ro)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(mutating_calls(calls), [])
                self.assertIn("cargo build", result.stdout)
                if usr_ro:
                    self.assertIn("bootc usr-overlay", result.stdout)
                else:
                    self.assertIn("already writable", result.stdout)
                self.assertIn("/usr/bin/tuna-compositor", result.stdout)
                self.assertIn("/usr/bin/runa-tuna", result.stdout)
                self.assertIn("glib-compile-schemas /usr/share/glib-2.0/schemas", result.stdout)
                self.assertIn(f"pkill -u {self.current_user()} -x runa-tuna", result.stdout)
                self.assertIn("five shell restarts", result.stdout)
                self.assertIn("nested session", result.stdout)
                self.assertIn("logout/re-login is required", result.stdout)

    def test_release_no_sudo_and_no_restart(self):
        result, calls = self.run_hot_patch(
            "--release", "--no-sudo", "--no-restart", "compositor", "shell-gtk",
            usr_ro=True, include_sudo=False,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        names = [name for name, _ in calls]
        self.assertIn("bootc", names)
        self.assertNotIn("pkill", names)
        cargo_calls = [args for name, args in calls if name == "cargo" and args[0] == "build"]
        self.assertIn("--release", cargo_calls[0])
        install_calls = [args for name, args in calls if name == "install"]
        self.assertTrue(all("/target/release/" in args[1] for args in install_calls))

    def test_pkill_no_match_is_ok_and_syntax_error_fails(self):
        ok_result, _ = self.run_hot_patch("shell-gtk", pkill_rc=1)
        self.assertEqual(ok_result.returncode, 0, ok_result.stderr)
        self.assertIn("no running tuna-shell-gtk", ok_result.stdout)

        err_result, _ = self.run_hot_patch("shell-gtk", pkill_rc=2)
        self.assertNotEqual(err_result.returncode, 0)

    def test_cargo_failure_stops_before_touching_usr(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            bin_dir = tmp_path / "bin"
            bin_dir.mkdir()
            for name in ("findmnt", "bootc", "install", "glib-compile-schemas", "pkill", "sudo"):
                stub_path = bin_dir / name
                stub_path.write_text(STUB, encoding="utf-8")
                stub_path.chmod(0o755)
            cargo_stub = bin_dir / "cargo"
            cargo_stub.write_text("#!/bin/sh\necho 'build error' >&2\nexit 101\n", encoding="utf-8")
            cargo_stub.chmod(0o755)
            calls_file = tmp_path / "calls.jsonl"
            calls_file.touch()
            env = dict(os.environ, PATH=f"{bin_dir}:{os.environ.get('PATH', '')}", CALLS=str(calls_file), STUB_USR_RO="1")
            result = subprocess.run([sys.executable, str(SCRIPT)], env=env, capture_output=True, text=True, timeout=30)
            calls = [json.loads(line) for line in calls_file.read_text(encoding="utf-8").splitlines() if line]
            self.assertEqual(result.returncode, 101)
            self.assertEqual(calls, [])

    def test_current_user_prefers_sudo_user_when_root_and_statvfs_fallback(self):
        with mock.patch.object(os, "geteuid", return_value=0), mock.patch.dict(os.environ, {"SUDO_USER": "alice"}):
            self.assertEqual(hot_patch.current_user(), "alice")

        class FakeStatVfs:
            def __init__(self, f_flag):
                self.f_flag = f_flag

        with mock.patch.object(hot_patch.shutil, "which", return_value=None):
            with mock.patch.object(os, "statvfs", return_value=FakeStatVfs(os.ST_RDONLY)):
                self.assertTrue(hot_patch.is_usr_read_only(Path("/usr")))
            with mock.patch.object(os, "statvfs", return_value=FakeStatVfs(0)):
                self.assertFalse(hot_patch.is_usr_read_only(Path("/usr")))

    def test_shell_gtk_install_does_not_depend_on_prebuilt_extensions_file(self):
        with tempfile.TemporaryDirectory() as tmp:
            empty_root = Path(tmp)
            usr_dir = empty_root / "usr"
            buf = []
            with mock.patch("builtins.print", side_effect=lambda *a, **kw: buf.append(" ".join(str(x) for x in a))):
                hot_patch.install_components(["shell-gtk", "extensions"], empty_root, usr_dir, release=False, use_sudo=False, dry_run=True)
            out = "\n".join(buf)
            self.assertIn(str(usr_dir / "bin" / "tuna-shell-gtk"), out)
            self.assertIn(str(usr_dir / "bin" / "tuna-extensions"), out)

    def test_missing_bootc_when_usr_read_only_fails_cleanly(self):
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            bin_dir = tmp_path / "bin"
            bin_dir.mkdir()
            usr_dir = tmp_path / "usr"
            usr_dir.mkdir()
            for name in ("findmnt", "cargo", "install", "glib-compile-schemas", "pkill", "sudo"):
                stub_path = bin_dir / name
                stub_path.write_text(STUB, encoding="utf-8")
                stub_path.chmod(0o755)
            calls_file = tmp_path / "calls.jsonl"
            calls_file.touch()
            env = dict(os.environ, PATH=str(bin_dir), CALLS=str(calls_file), STUB_USR_RO="1")
            result = subprocess.run(
                [sys.executable, str(SCRIPT), "--usr-dir", str(usr_dir), "schemas"],
                env=env,
                capture_output=True,
                text=True,
                timeout=30,
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("'bootc' was not found on PATH", result.stderr)


if __name__ == "__main__":
    unittest.main()
