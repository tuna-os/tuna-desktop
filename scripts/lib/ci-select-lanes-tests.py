#!/usr/bin/env python3
"""ci-select-lanes picks real coverage and stays in step with ci.yml."""
import fnmatch
import importlib.machinery
import importlib.util
import json
import os
import re
import shutil
import subprocess
import tempfile
import unittest
from datetime import datetime, timezone
from pathlib import Path

import parity_ledger
import yaml

ROOT = Path(__file__).resolve().parents[2]
_loader = importlib.machinery.SourceFileLoader("ci_select_lanes", str(ROOT / "scripts/ci-select-lanes"))
_spec = importlib.util.spec_from_loader(_loader.name, _loader)
m = importlib.util.module_from_spec(_spec)
_loader.exec_module(m)
# GitHub's expression syntax and implicit success(), as ci-pac-job runs them.
_loader = importlib.machinery.SourceFileLoader("ci_pac_job", str(ROOT / "scripts/ci-pac-job"))
_spec = importlib.util.spec_from_loader(_loader.name, _loader)
pac = importlib.util.module_from_spec(_spec)
_loader.exec_module(pac)

# Colour sources the selector owns outright (OWNED, no rotation).
COLOUR_SOURCES = ("crates/compositor/src/color_manager", "crates/compositor/src/screencast.rs")
COLOUR_LANES = ["drm-smoke", "gtk-shell", "arch-package", "marlin-vm"]

def evaluate(expression, event, check_on_github="", core_apps_only=False, sound_gates_only=False):
    """A job's `if:` or `name:` for an event: the subset of GitHub's
    expression syntax ci.yml's gates use (event name, CI_CHECK_ON_GITHUB,
    the narrow dispatch inputs, !cancelled(), ==, !=, &&, ||, which return an operand)."""
    body = str(expression).strip()
    if body.startswith("${{"):
        body = body[3:-2]
    names = {"github.event_name": repr(event), "vars.CI_CHECK_ON_GITHUB": repr(check_on_github),
             "inputs.core_apps_only": repr(core_apps_only), "inputs.sound_gates_only": repr(sound_gates_only),
             "!cancelled()": "True", "&&": " and ", "||": " or ", "!": " not "}
    tokens = re.findall(r"'[^']*'|!cancelled\(\)|[\w.-]+|&&|\|\||==|!=|!|[()]|\S", body)
    python = []
    for token in tokens:
        if token in names:
            python.append(names[token])
        elif token in ("==", "!=", "(", ")") or token.startswith("'"):
            python.append(token)
        else:
            raise AssertionError(f"unexpected token {token!r} in {expression!r}")
    return eval(" ".join(python), {"__builtins__": {}}, {})


def pr(*changed, run=0, size=2):
    return m.select("pull_request", run, size, list(changed))[0]


class Selection(unittest.TestCase):
    def test_the_restore_login_time_proof_runs_where_it_is_timed(self):
        for path in ("scripts/tuna-restore-login-time-proof", "scripts/lib/restore_login_time.py"):
            with self.subTest(path=path):
                self.assertEqual(pr(path), ["desktop-proofs"])
        # Its client is also the one of the gtk-shell restore proof.
        self.assertEqual(pr("crates/compositor/examples/tuna-session-restore-client.rs"),
                         ["hotplug", "desktop-proofs", "gtk-shell"])
    def test_the_animation_policys_files_run_their_drm_gate(self):
        # D-ANIMATIONS-SOFTWARE (#1542), whatever the rotation picked.
        for path in ("crates/shell-control-schema/src/motion.rs",
                     "crates/shell-control-schema/src/gsettings.rs",
                     "crates/shell-gtk/src/motion.rs"):
            for run in range(8):
                self.assertIn("drm-smoke", pr(path, run=run), path)

    def test_main_schedule_and_dispatch_run_every_lane_but_the_queue_smoke(self):
        # Their full gtk-shell job proves every gate the smoke does.
        battery = [lane for lane in m.LANES if lane != "gtk-shell-smoke"]
        for event in ("push", "schedule", "workflow_dispatch"):
            self.assertEqual(m.select(event, 7, 2, [])[0], battery)

    def test_a_light_push_runs_the_fast_battery_only(self):
        # Batched push battery (#2062): light = check + gtk-shell-smoke,
        # full (and the default) = every lane but the smoke.
        self.assertEqual(m.select("push", 7, 2, [], push_battery="light")[0],
                         ["gtk-shell-smoke"])
        battery = [lane for lane in m.LANES if lane != "gtk-shell-smoke"]
        self.assertEqual(m.select("push", 7, 2, [], push_battery="full")[0], battery)
        # The flag never lightens schedule/dispatch/merge_group.
        self.assertEqual(m.select("schedule", 7, 2, [], push_battery="light")[0], battery)
        self.assertEqual(m.select("merge_group", 7, 2, [], push_battery="light")[0],
                         ["gtk-shell-smoke"])

    def test_a_merge_group_runs_the_fast_battery_only(self):
        # The queue waits for check and one GTK session, whatever the queued
        # pull requests changed; the push to main the group becomes runs
        # every lane.
        self.assertEqual(m.MERGE_QUEUE, ["gtk-shell-smoke"])
        for changed in ([], ["docs/x.md"], ["Cargo.lock", "crates/compositor/src/lib.rs"]):
            for run in range(4):
                self.assertEqual(m.select("merge_group", run, 2, changed)[0], ["gtk-shell-smoke"])

    def test_desktop_proofs_replace_their_three_lanes(self):
        # One lane runs the grid-cancel comparison, app content and the
        # scroll-mode strip; each proof's inputs select it.
        for old in ("app-content", "scroll-proof", "grid-cancel-comparison"):
            self.assertNotIn(old, m.LANES)
        self.assertIn("desktop-proofs", m.CORE)
        for path in ("scripts/tuna-app-content", "scripts/tuna-scroll-proof",
                     "scripts/tests/test_grid_cancel_comparison.py"):
            for run in (0, 4):
                self.assertEqual(pr(path, run=run), ["desktop-proofs"], path)
        self.assertEqual(m.NEEDS["docs-shots"], ["journey", "desktop-proofs"])

    def test_gnome_reference_capture_tooling_runs_desktop_proofs(self):
        for path in ("scripts/tuna-gnome-reference",
                     "scripts/lib/tuna-gnome-reference-tests.sh",
                     "scripts/tuna-workspace-motion-reference",
                     "scripts/lib/tuna-workspace-motion-reference-tests.py",
                     "scripts/tuna-swipe-motion-reference",
                     "scripts/lib/tuna-swipe-motion-reference-tests.py",
                     "tests/gnome-reference/workspace-motion.js",
                     "tests/gnome-reference/swipe-motion.js",
                     "tests/gnome-reference/workspace-swipe.js",
                     "scripts/tuna-desktop-motion-reference",
                     "scripts/lib/tuna-desktop-motion-reference-tests.py",
                     "scripts/lib/tuna-desktop-motion-tests.mjs",
                     "tests/gnome-reference/desktop-motion.js",
                     "scripts/tuna-transient-motion-reference",
                     "scripts/lib/tuna-transient-motion-reference-tests.py",
                     "scripts/lib/tuna-transient-motion-tests.mjs",
                     "tests/gnome-reference/transient-motion.js",
                     "scripts/tuna-popup-motion-reference",
                     "scripts/lib/tuna-popup-motion-reference-tests.py",
                     "scripts/lib/tuna-popup-motion-tests.mjs",
                     "tests/gnome-reference/popup-motion.js",
                     "tests/gnome-reference/popup-motion-reference.json",
                     "scripts/tuna-message-motion-reference",
                     "scripts/lib/tuna-message-motion-reference-tests.py",
                     "scripts/lib/tuna-message-motion-tests.mjs",
                     "tests/gnome-reference/message-motion.js",
                     "scripts/tuna-shield-motion-reference",
                     "scripts/lib/tuna-shield-motion-reference-tests.py",
                     "scripts/lib/tuna-shield-motion-tests.mjs",
                     "tests/gnome-reference/shield-motion.js",
                     "scripts/tuna-overview-transitions-reference",
                     "scripts/lib/tuna-overview-transitions-reference-tests.py",
                     "tests/gnome-reference/overview-transitions.js",
                     "scripts/tuna-overview-thumbnails-reference",
                     "scripts/lib/tuna-overview-thumbnails-reference-tests.py",
                     "scripts/lib/tuna-overview-thumbnails-tests.mjs",
                     "tests/gnome-reference/overview-thumbnails.js",
                     "scripts/tuna-overview-drag-reference",
                     "scripts/lib/tuna-overview-drag-reference-tests.py",
                     "scripts/lib/tuna-overview-drag-tests.mjs",
                     "tests/gnome-reference/overview-drag.js",
                     "scripts/tuna-overview-dash-reference",
                     "scripts/lib/tuna-overview-dash-reference-tests.py",
                     "scripts/lib/tuna-overview-dash-tests.mjs",
                     "tests/gnome-reference/overview-dash.js",
                     "tests/gnome-reference/overview-dash-reference.json",
                     "scripts/tuna-overview-hover-panel-reference",
                     "scripts/lib/tuna-overview-hover-panel-reference-tests.py",
                     "scripts/lib/tuna-overview-hover-panel-tests.mjs",
                     "tests/gnome-reference/overview-hover-panel.js",
                     "scripts/tuna-pointer-a11y-reference",
                     "scripts/lib/tuna-pointer-a11y-reference-tests.py",
                     "tests/gnome-reference/pointer-a11y.js",
                     "scripts/tuna-ibus-candidates-reference",
                     "scripts/lib/tuna-ibus-candidates-reference-tests.py",
                     "tests/gnome-reference/ibus-candidates.js",
                     "tests/gnome-reference/ibus-client.py",
                     "tests/gnome-reference/close-dialog.js",
                     "scripts/lib/tuna-close-dialog-compare",
                     "tests/gnome-reference/keyring-prompt.js",
                     "scripts/lib/tuna-keyring-prompt-compare",
                     "tests/gnome-reference/notifications.js",
                     "scripts/lib/tuna-notify-capture-client.py",
                     "scripts/lib/tuna-parity-notifications.sh",
                     "scripts/lib/tuna-notifications-compare",
                     "scripts/lib/tuna-notifications-capture-tests.py",
                     "tests/gnome-reference/settings-scenes.js",
                     "tests/gnome-reference/settings-fixtures.py",
                     "scripts/tuna-settings-scenes-reference",
                     "scripts/lib/tuna-settings-scenes-reference-tests.py",
                     "scripts/tuna-parity-capture",
                     "scripts/lib/tuna-parity-close-dialog.sh"):
            for run in (0, 4):
                self.assertEqual(pr(path, run=run), ["desktop-proofs"], path)

    def test_the_keyring_prompt_client_runs_both_proofs_that_drive_it(self):
        # P-SY-19's paired frames, and G-ORCA-SPEECH-DIALOG-SECRET.
        for run in (0, 4):
            self.assertEqual(pr("scripts/lib/tuna-keyring-prompt-client.sh", run=run),
                             ["desktop-proofs", "orca-speech"])

    def test_the_measured_pointer_a11y_reference_runs_what_reads_it(self):
        # The distiller's tests, and G-A11Y-DWELL-CHOOSER's measured layout.
        self.assertEqual(pr("tests/gnome-reference/pointer-a11y-reference.json"),
                         ["desktop-proofs", "gtk-shell"])

    def test_the_measured_candidate_popup_reference_runs_what_uses_it(self):
        # The distiller's lane, and G-IME-CANDIDATES' candidate rows.
        for run in (0, 4):
            self.assertEqual(pr("tests/gnome-reference/ibus-candidates-reference.json", run=run),
                             ["desktop-proofs", "gtk-shell"])

    def test_the_measured_close_dialog_reference_runs_what_reads_it(self):
        # The capture tooling's lane, and G-CLOSE-DIALOG's measured sizes.
        for run in (0, 4):
            self.assertEqual(pr("tests/gnome-reference/close-dialog-reference.json", run=run),
                             ["desktop-proofs", "gtk-shell"])

    def test_the_measured_keyring_reference_runs_what_reads_it(self):
        # G-KEYRING-PROMPTER's measured sizes.
        for run in (0, 4):
            self.assertEqual(pr("tests/gnome-reference/keyring-prompt-reference.json", run=run),
                             ["gtk-shell"])

    def test_the_keyring_gates_run_the_size_checks_own_test(self):
        # tuna-gnome-reference-tests.sh runs its size check in desktop-proofs.
        for run in (0, 4):
            lanes = pr("scripts/lib/tuna-keyring-prompter-proof.sh", run=run)
            self.assertIn("desktop-proofs", lanes)
            self.assertIn("gtk-shell", lanes)

    def test_the_measured_swipe_reference_runs_what_reads_it(self):
        # The distiller's lane, and G-SWIPE-GNOME51's replay of the capture.
        for run in (0, 4):
            self.assertEqual(pr("tests/gnome-reference/swipe-motion-reference.json", run=run),
                             ["desktop-proofs", "gtk-shell"])

    def test_the_measured_transient_reference_runs_what_reads_it(self):
        # The distiller's lane, and G-TRANSIENT-CLOSE-CLOCK's mid-close frame.
        # The unit tests that embed it run in check, on every pull request.
        self.assertIn("check", m.WORKFLOW_ALWAYS_ON_JOBS)
        for run in (0, 4):
            self.assertEqual(pr("tests/gnome-reference/transient-motion-reference.json", run=run),
                             ["desktop-proofs", "gtk-shell"])

    def test_the_measured_message_motion_reference_runs_what_reads_it(self):
        # The distiller's lane, and the message and keyboard popup gates. The
        # shell's and compositor's unit tests embed it and run in check.
        self.assertIn("check", m.WORKFLOW_ALWAYS_ON_JOBS)
        for run in (0, 4):
            self.assertEqual(pr("tests/gnome-reference/message-motion-reference.json", run=run),
                             ["desktop-proofs", "gtk-shell"])

    def test_the_measured_desktop_motion_reference_runs_what_reads_it(self):
        # The distiller's lane, and G-SCREENSHOT-FLASH-CLOCK's opacities.
        for run in (0, 4):
            self.assertEqual(pr("tests/gnome-reference/desktop-motion-reference.json", run=run),
                             ["desktop-proofs", "gtk-shell"])

    def test_the_measured_shield_motion_reference_runs_what_reads_it(self):
        # The distiller's lane, and the compositor's G-LOCK-SLIDE curtain.
        for run in (0, 4):
            self.assertEqual(pr("tests/gnome-reference/shield-motion-reference.json", run=run),
                             ["desktop-proofs", "gtk-shell"])

    def test_the_measured_overview_transitions_reference_runs_what_reads_it(self):
        # The distiller's lane. The compositor and shell-gtk tests that embed
        # it (P-AN-07) run in check, on every pull request.
        self.assertIn("check", m.WORKFLOW_ALWAYS_ON_JOBS)
        for run in (0, 4):
            self.assertEqual(pr("tests/gnome-reference/overview-transitions-reference.json", run=run),
                             ["desktop-proofs"])

    def test_shared_inputs_run_every_lane(self):
        for path in (".github/workflows/ci.yml", "Cargo.lock", "Cargo.toml", "rust-toolchain.toml",
                     "third-party/smithay/src/lib.rs", "scripts/ci-prepare-artifacts",
                     "scripts/tuna-nested", ".github/actions/ci-tool/action.yml",
                     "scripts/lib/tuna-proof-session", "scripts/lib/tuna-proof-preflight"):
            self.assertEqual(pr("docs/x.md", path), m.LANES, path)

    def test_a_selector_edit_selects_no_lane_of_its_own(self):
        # check runs these tests on every pull request; every lane runs on
        # main. The selector's own edit must not cost a full PR run, and the
        # other files of the change still select their lanes.
        self.assertEqual(pr("scripts/ci-select-lanes", "scripts/lib/ci-select-lanes-tests.py"), [])
        self.assertEqual(pr("scripts/ci-select-lanes", "scripts/tuna-app-content"), ["desktop-proofs"])
        self.assertEqual(pr("scripts/ci-select-lanes", "Cargo.lock"), m.LANES)
        # The reusable-workflow selector picks workflows, not lanes.
        self.assertEqual(pr("scripts/ci-select-workflows"), [])

    def test_the_prebuilt_test_runner_runs_check_alone(self):
        self.assertEqual(pr("scripts/tuna-prebuilt-test", "scripts/lib/tuna-prebuilt-test-tests.py"), [])

    def test_pipelines_as_code_files_run_no_lane(self):
        lanes, reason = m.select("pull_request", 0, 2, [".tekton/check.yaml", "scripts/ci-pac-job"])
        self.assertEqual(lanes, [])
        self.assertIn("Pipelines-as-Code", reason)

    def test_the_flake_runs_the_nix_package_lane(self):
        # #1365: the flake shipped with an attribute nixpkgs does not have
        # and never evaluated; only nix-package builds it. No rotation: the
        # lane is a release build from scratch.
        for run in range(len(m.ROTATION)):
            self.assertEqual(pr("flake.nix", "flake.lock", "runa/nix", run=run), ["nix-package"])
        self.assertNotIn("nix-package", m.ROTATION)

    def test_the_copr_spec_runs_the_fedora_package_lane(self):
        # #1365: the spec is built into an RPM only by fedora-package.
        for run in range(len(m.ROTATION)):
            for path in ("packaging/copr/tuna-desktop.spec", ".copr/Makefile", "scripts/tuna-copr-srpm"):
                self.assertEqual(pr(path, run=run), ["fedora-package"], path)
        self.assertNotIn("fedora-package", m.ROTATION)

    def test_the_fedora_package_job_builds_as_copr_does(self):
        # COPR runs .copr/Makefile's srpm target, then rebuilds the SRPM with
        # no define: the version must be in the spec the SRPM carries.
        ci = (ROOT / ".github/workflows/ci.yml").read_text()
        job = ci.split("\n  fedora-package:\n", 1)[1].split("\n  aur-package:\n", 1)[0]
        self.assertIn("make -f .copr/Makefile srpm ", job)
        self.assertIn("rpmbuild --rebuild ", job)
        for bypass in ("rpmbuild -b", "--define", "tuna_semver"):
            self.assertNotIn(bypass, job)
        # A stamp equal to the spec's fallback would not show a lost one.
        stamp = re.search(r"^ +semver=(\S+)$", job, re.MULTILINE)[1]
        self.assertNotIn(stamp, (ROOT / "packaging/copr/tuna-desktop.spec").read_text())
        # The source RPM lies beside the package: dnf must not install it.
        self.assertIn("dnf -y install fedora-rpms/tuna-desktop-[0-9]*.x86_64.rpm", job)

    def test_the_fedora_package_job_proves_the_installed_rpm(self):
        ci = (ROOT / ".github/workflows/ci.yml").read_text()
        job = ci.split("\n  fedora-package:\n", 1)[1].split("\n  marlin-image:\n", 1)[0]
        self.assertIn("TUNA_PROOF_BIN_DIR: /usr/bin", job)
        self.assertIn("scripts/tuna-gtk-shell-proof --smoke-only --artifacts fedora-package-artifacts", job)
        self.assertIn("dnf -y builddep", job)
        self.assertNotIn("--nodeps", job)
        self.assertNotIn("--skip-broken", job)
        # Fedora 45's dnf is dnf5: builddep comes from dnf5-plugins. A tool
        # Fedora does not package must fail the lane, not skip a gate.
        self.assertIn("dnf5-plugins", job)
        self.assertNotIn("--skip-unavailable", job)
        self.assertIn("fedora-package", ci.split("\n  ci-gate:", 1)[1].split("\n    steps:", 1)[0])

    def test_the_aur_recipe_generator_runs_only_the_aur_package_lane(self):
        # #1365: only aur-package builds the tuna-desktop-git recipe.
        for run in range(len(m.ROTATION)):
            self.assertEqual(pr("scripts/tuna-aur-recipe", run=run), ["aur-package"])
            # The generator derives it from the Arch recipe.
            self.assertEqual(pr("packaging/arch/PKGBUILD", run=run), [
                "portal-security", "remote-security", "niri-parity", "arch-package", "aur-package",
                "marlin-image", "marlin-vm"])
        self.assertNotIn("aur-package", m.ROTATION)

    def test_the_aur_package_job_proves_the_installed_package(self):
        ci = (ROOT / ".github/workflows/ci.yml").read_text()
        job = ci.split("\n  aur-package:\n", 1)[1].split("\n  marlin-image:\n", 1)[0]
        self.assertIn("scripts/tuna-aur-recipe --source-url", job)
        self.assertIn("fetch-depth: 0", job)
        self.assertIn("su - builder", job)
        self.assertIn("makepkg --printsrcinfo", job)
        self.assertIn("pacman -U", job)
        self.assertIn('TUNA_REQUIRE_PAM_WRAPPER: "1"', job)
        self.assertIn("TUNA_PROOF_BIN_DIR: /usr/bin", job)
        self.assertIn("scripts/tuna-gtk-shell-proof --smoke-only --artifacts aur-package-artifacts", job)
        for skip in ("--nodeps", "--nocheck", "--skippgpcheck", "secrets.", "permissions:"):
            self.assertNotIn(skip, job)
        self.assertIn("aur-package", ci.split("\n  ci-gate:", 1)[1].split("\n    steps:", 1)[0])

    def test_docs_only_runs_no_lane(self):
        self.assertEqual(pr("README.md", "docs/perf/x.md", ".github/workflows/fuzz.yml",
                            "scripts/lib/ledger-tests.py", "fuzz/Cargo.toml"), [])

    def test_third_party_markdown_runs_no_lane(self):
        self.assertEqual(pr("docs/adr/0001-nested-backend-smithay-pin.md",
                            "third-party/smithay/ROOST-PATCH.md",
                            "third-party/reis/ROOST-PATCH.md"), [])
        for path in ("third-party/smithay/Cargo.toml",
                     "third-party/smithay/INITIAL-API-PATCH.diff"):
            self.assertEqual(pr(path), m.LANES, path)

    def test_doc_reference_resolver_runs_no_lane(self):
        # #1219: the check job runs the resolver, its self-test and allowlist;
        # no proof lane reads them.
        for run in (0, 4):
            self.assertEqual(pr("scripts/tuna-doc-refs", "scripts/lib/tuna-doc-refs-tests.py",
                                "scripts/lib/tuna-doc-refs-allowlist.txt", run=run), [])

    def test_crate_boundary_rules_run_no_lane_and_manifests_keep_their_lanes(self):
        # #784: check runs the layering checker and its self-test on every
        # pull request and merge group; no proof lane reads the rules.
        for run in (0, 4):
            self.assertEqual(pr(".crate-boundaries.toml", "scripts/tuna-crate-boundaries",
                                "scripts/tests/test_crate_boundaries.py", run=run), [])
        # A crate manifest is code: check enforces its layering and its
        # lanes still run; the workspace manifest still runs every lane.
        self.assertIn("gtk-shell", pr(".crate-boundaries.toml", "crates/output/Cargo.toml"))
        self.assertEqual(pr(".crate-boundaries.toml", "Cargo.toml"), m.LANES)
        # #1366: the wallpaper drop's background record is shell and
        # compositor runtime code, so it runs the core lanes like any crate.
        for path in ("crates/background/Cargo.toml", "crates/background/src/lib.rs"):
            lanes = pr(path)
            self.assertTrue(set(m.CORE) <= set(lanes), (path, lanes))

    def test_code_runs_gtk_shell_and_a_rotating_slice_with_producers(self):
        seen = set()
        for run in range(len(m.ROTATION)):
            lanes = pr("crates/compositor/src/lib.rs", run=run)
            self.assertIn("gtk-shell", lanes)
            rotated = set(m.rotation(run, 2))
            self.assertEqual(len(rotated), 2)
            self.assertTrue(rotated <= set(lanes))
            for lane in lanes:
                self.assertTrue(set(m.NEEDS.get(lane, [])) <= set(lanes), (run, lane))
            seen |= rotated
        self.assertEqual(seen, set(m.ROTATION))

    def test_rotation_size_is_clamped(self):
        self.assertEqual(m.rotation(3, 0), [])
        self.assertEqual(sorted(m.rotation(3, 99)), sorted(m.ROTATION))

    def test_owned_paths_run_their_lane_without_rotation(self):
        self.assertEqual(pr("scripts/tuna-scroll-proof"), ["desktop-proofs"])
        for path in ("crates/compositor/src/windows.rs",
                     "crates/compositor/src/wm_preferences.rs",
                     "crates/compositor/src/strip_dbus.rs",
                     "crates/compositor/src/animation.rs",
                     "crates/compositor/src/animation_settings.rs",
                     "crates/compositor/src/spring.rs",
                     "crates/compositor/src/workspace_slide.rs",
                     "crates/compositor/src/window_lifecycle.rs",
                     "crates/compositor/tests/windows.rs",
                     "crates/compositor/src/dnd_overview.rs",
                     "crates/compositor/src/runtime.rs",
                     "crates/compositor/src/mosaic_layout.rs",
                     "crates/compositor/src/windows/mosaic.rs",
                     "crates/compositor/tests/data_device.rs"):
            self.assertIn("desktop-proofs", pr(path), path)
        # Its nested proof (G-MOSAIC-FLOAT and the other gates) runs there.
        self.assertIn("gtk-shell", pr("crates/compositor/src/windows/mosaic.rs"))
        # The slide's axis is proven by gtk-shell's G-SCROLL-VERTICAL-SLIDE:
        # its own mapping, whatever CORE holds.
        self.assertIn("gtk-shell", dict(m.CODE_OWNED)["crates/compositor/src/workspace_slide.rs"])
        # So does the strip's D-Bus interface's (G-SCROLL-SCRIPTING).
        self.assertIn("gtk-shell", pr("crates/compositor/src/strip_dbus.rs"))
        # The vkms gates (D-*) live in the DRM smoke; its qualification
        # closure adds the native colour consumer (NEEDS: marlin-vm, which
        # needs arch-package).
        self.assertEqual(pr("scripts/tuna-drm-smoke"), ["drm-smoke", "arch-package", "marlin-vm"])
        # D-INPUT-AT-STARTUP's helper and its tests run in the DRM smoke.
        for path in ("scripts/lib/drm_input_startup.py", "scripts/tests/test_drm_input_startup.py"):
            for run in (0, 4, 19):
                with self.subTest(path=path, run=run):
                    self.assertEqual(pr(path, run=run), ["drm-smoke", "arch-package", "marlin-vm"])
        # D-TOUCHPAD-PINCH-HOLD's fling comparison is tested beside it (#593).
        for run in (0, 4, 19):
            with self.subTest(run=run):
                self.assertEqual(pr("scripts/lib/drm_touchpad_fling.py", run=run),
                                 ["drm-smoke", "arch-package", "marlin-vm"])
        # The two-output vkms leg (scripts/tuna-drm-dual) runs in drm-smoke.
        for path in ("scripts/tuna-drm-dual", "scripts/lib/drm_dual.py",
                     "scripts/lib/drm_kms_readback.py", "scripts/tests/test_drm_dual.py"):
            for run in (0, 4, 19):
                with self.subTest(path=path, run=run):
                    self.assertEqual(pr(path, run=run), ["drm-smoke", "arch-package", "marlin-vm"])
        # Monitors configured for DRM lease: its D-LEASE-CONFIGURED.
        for path in ("crates/compositor/src/monitors.rs", "crates/compositor/src/drm/lease.rs",
                     "scripts/lib/tuna-drm-lease-probe.c"):
            for run in (0, 4, 19):
                with self.subTest(path=path, run=run):
                    self.assertIn("drm-smoke", pr(path, run=run))
        self.assertEqual(pr("docs/walkthrough.tsv"), ["gtk-shell"])
        # The extension broker's gates (G-EXTENSION-BROKER,
        # G-EXTENSION-BROKER-SHELL) need no other lane.
        for path in ("crates/extension/src/bin/broker.rs", "crates/extension/src/bin/hello.rs",
                     "crates/extension/src/broker_process.rs",
                     # Its opt-in wiring: G-EXTENSION-BROKER-SHELL.
                     "crates/compositor/src/extension_broker.rs",
                     "crates/shell-common/src/extensions/remote.rs",
                     "crates/extension/src/system_status.rs",
                     "crates/extension/src/link.rs",
                     "crates/extension/tests/broker.rs",
                     # The dbus-talk filter's process tests run there too.
                     "crates/extension/src/bus_proxy.rs", "crates/extension/src/sandbox.rs",
                     "crates/extension/src/supervisor.rs",
                     "crates/extension/tests/dbus_proxy.rs"):
            with self.subTest(path=path):
                self.assertEqual(pr(path), ["gtk-shell"])
        # The extension scope's limits are enforced only in drm-smoke
        # (D-EXTENSION-MEMORY); gtk-shell proves the request for them.
        for run in (0, 4, 19):
            with self.subTest(run=run):
                self.assertEqual(pr("crates/extension/src/scope.rs", run=run),
                                 ["drm-smoke", "gtk-shell", "arch-package", "marlin-vm"])
                for path in ("crates/extension/tests/memory_limit.rs",
                             "scripts/tuna-extension-memory-proof"):
                    self.assertEqual(pr(path, run=run), ["drm-smoke", "arch-package", "marlin-vm"])
        # The shard manifest also lists the gates journey checks.
        self.assertEqual(pr("scripts/lib/tuna-proof-shards.manifest"), ["journey", "gtk-shell"])
        self.assertEqual(pr("scripts/tuna-greeter-proof"), ["journey", "gtk-shell", "orca-speech"])
        self.assertEqual(pr("scripts/lib/tuna-gdm-mock.py"), ["journey", "gtk-shell", "orca-speech"])
        self.assertEqual(pr("scripts/lib/org.gnome.login-screen.gschema.xml"),
                         ["journey", "gtk-shell", "orca-speech"])
        # The greeter's unit tests run in check; its proof in gtk-shell.
        self.assertIn("gtk-shell", pr("crates/greeter/src/main.rs"))
        self.assertEqual(pr("packaging/marlin/vm-lane/Containerfile"),
                         ["arch-package", "marlin-image", "marlin-vm"])
        # The Marlin VM gates (V-*) live in the VM lane.
        self.assertEqual(pr("scripts/tuna-vm-lane"), ["arch-package", "marlin-vm"])
        # The nested GTK gates (G-*) live in the GTK shell proof; journey
        # runs it against the installed package.
        self.assertEqual(pr("scripts/tuna-gtk-shell-proof"), ["journey", "gtk-shell"])
        self.assertEqual(pr("scripts/lib/tuna-proof-shards.manifest"), ["journey", "gtk-shell"])
        # G-VISUAL-BELL, G-X11-BELL, G-XSETTINGS-SOUNDS, G-QS-VOLUME-FEEDBACK
        # (#353), G-QS-MIC-FEEDBACK and G-SOUND-ALERT-THEME (#1733) are sourced into it, with
        # their pixel reader.
        # G-EXTENSIONS's icon tone reader (#1969) is run by it too.
        for path in ("scripts/lib/tuna-sound-alerts-proof.sh", "scripts/lib/tuna-bell-pixels.py",
                     "scripts/lib/tuna-icon-tone.py"):
            self.assertEqual(pr(path), ["journey", "gtk-shell"], path)
        # G-OSK-* live in the OSK proof the gtk-shell job runs.
        for path in ("scripts/tuna-osk-proof", "scripts/lib/tuna-osk-probe.py",
                     "scripts/lib/tuna-osk-proof.py"):
            self.assertEqual(pr(path), ["gtk-shell"], path)
        # G-THUNDERBOLT-* live in the boltd proof the same job runs.
        for path in ("scripts/tuna-thunderbolt-proof", "scripts/lib/tuna-bolt-testbed.py"):
            self.assertEqual(pr(path), ["gtk-shell"], path)
        # M-* live in the magnifier proof the same job runs.
        for path in ("scripts/tuna-magnifier-proof", "scripts/lib/tuna-magnifier-probe.py",
                     "scripts/lib/tuna-magnifier-pixels.py", "scripts/lib/tuna-caret-probe.py"):
            self.assertEqual(pr(path), ["gtk-shell"], path)
        # G-SWITCH-USER-LOCK is in the lock proof, whatever the rotation picks.
        for run in range(len(m.ROTATION)):
            self.assertIn("gtk-shell", pr("crates/shell-common/src/user_switch.rs", run=run))
        self.assertEqual(pr("scripts/lib/vm_unlock_wake.py"), ["arch-package", "marlin-vm"])
        self.assertEqual(pr("scripts/lib/vm_notify_lock.py"), ["arch-package", "marlin-vm"])
        self.assertEqual(pr("scripts/lib/vm_notify_app.py"), ["arch-package", "marlin-vm"])
        self.assertEqual(pr("scripts/lib/vm_notify_persist.py"), ["arch-package", "marlin-vm"])
        self.assertEqual(pr("scripts/lib/vm_notify_sound.py"), ["arch-package", "marlin-vm"])
        self.assertEqual(pr("scripts/lib/vm_notify_settings.py"), ["arch-package", "marlin-vm"])
        self.assertEqual(pr("scripts/lib/vm_orca_settings.py"), ["arch-package", "marlin-vm"])
        self.assertEqual(pr("scripts/lib/vm_orca_persist.py"), ["arch-package", "marlin-vm"])
        self.assertEqual(pr("scripts/lib/vm_usb_protection.py"), ["arch-package", "marlin-vm"])
        self.assertEqual(pr("scripts/lib/vm_removable_media.py"), ["arch-package", "marlin-vm"])
        self.assertEqual(pr("scripts/lib/vm_mount_handler.py"), ["arch-package", "marlin-vm"])
        self.assertEqual(pr("scripts/lib/vm_encrypted_media.py"), ["arch-package", "marlin-vm"])
        self.assertEqual(pr("scripts/lib/vm_lock_fprint.py"), ["arch-package", "marlin-vm"])
        self.assertEqual(pr("scripts/lib/vm_lock_smartcard.py"), ["arch-package", "marlin-vm"])
        self.assertEqual(pr("scripts/lib/marlin_smartcard_image.py"), ["arch-package", "marlin-vm"])
        self.assertEqual(pr("scripts/check-marlin-smartcard-image"), ["arch-package", "marlin-vm"])
        self.assertEqual(pr("scripts/tuna-marlin-smartcard-image-proof"), ["arch-package", "marlin-vm"])
        self.assertEqual(pr("scripts/lib/vm_lock_keyring.py"), ["arch-package", "marlin-vm"])
        self.assertEqual(pr("scripts/lib/vm_lock_user_switch.py"), ["arch-package", "marlin-vm"])
        self.assertEqual(pr("scripts/lib/vm_lock_second_user.py"), ["arch-package", "marlin-vm"])
        # The fprintd mock serves the nested lock proof and V-LOCK-FPRINT,
        # whichever lanes the rotation would pick.
        for run in range(len(m.ROTATION)):
            self.assertEqual(pr("scripts/lib/tuna-fprintd-mock.py", run=run),
                             ["desktop-proofs", "gtk-shell", "arch-package", "marlin-vm"])
        self.assertEqual(pr("scripts/lib/vm_retention.py"), ["arch-package", "marlin-vm"])
        self.assertEqual(pr("scripts/lib/vm_datetime_persist.py"), ["arch-package", "marlin-vm"])
        self.assertEqual(pr("scripts/lib/vm_multitasking.py"), ["arch-package", "marlin-vm"])
        self.assertEqual(pr("scripts/lib/vm_focus_persist.py"), ["arch-package", "marlin-vm"])
        self.assertEqual(pr("scripts/lib/vm_background_persist.py"), ["arch-package", "marlin-vm"])
        self.assertEqual(pr("scripts/lib/vm_custom_shortcuts.py"), ["arch-package", "marlin-vm"])
        self.assertEqual(pr("packaging/marlin/vm-lane/tuna-vm-retention-tick.c"),
                         ["arch-package", "marlin-image", "marlin-vm"])
        # The nested GTK gates (G-*) live in the GTK shell proof; journey
        # runs it against the installed package.
        self.assertEqual(pr("scripts/tuna-gtk-shell-proof"), ["journey", "gtk-shell"])
        # MP-*, WL-*, X11-* window-motion gates and the capture they pair with.
        for path in ("scripts/tuna-motion-pairing-proof", "scripts/tuna-x11-icon-geometry-proof",
                     "scripts/tuna-modal-dim-proof", "scripts/lib/tuna-x11-modal-client.py",
                     "scripts/lib/motion_pairing.py",
                     # G-SCREENSHOT-FLASH-* (#492).
                     "scripts/tuna-screenshot-flash-proof",
                     "scripts/lib/tuna-screenshot-flash-client.py",
                     "tests/gnome-reference/motion-reference.json",
                     # G-WORKSPACE-SLIDE-GNOME51 reads it.
                     "tests/gnome-reference/workspace-motion-reference.json"):
            self.assertEqual(pr(path), ["gtk-shell"], path)
        for path in ("scripts/lib/tuna-gtk3-portal-proof.py", "scripts/lib/tuna_gtk3_portal_evidence.py",
                     "scripts/lib/tuna_picker_gtk3.py", "scripts/lib/tuna-portal-filechooser-client.py"):
            self.assertIn("portal-security", pr(path), path)
        # The page that describes the ledger holds no row (#2292).
        self.assertEqual(pr("docs/parity-ledger.md"), [])
        self.assertEqual(pr("scripts/lib/parity_ledger.py"), pr("scripts/tuna-ledger"))
        self.assertEqual(pr("docs/parity/P-WM-07.md"),
                         ["journey", "drm-smoke", "hotplug", "desktop-proofs", "gtk-shell", "orca-speech", "portal-security",
                          "remote-security", "blur-parity", "session-restore-gtk", "arch-package",
                          "marlin-vm", "parity-ledger"])
        # The rounded-blur parity harness and the blur code it alone covers.
        for path in ("scripts/tuna-blur-parity", "scripts/lib/tuna-blur-parity.py",
                     "tests/blur-reference/blur.js", "scripts/lib/background_effect_oracle.py",
                     "scripts/tuna-background-effect-proof", "scripts/tuna-toplevel-drag-proof",
                     "scripts/tuna-toplevel-drag-firefox-proof",
                     "scripts/lib/tuna-background-effect-client.c"):
            self.assertEqual(pr(path), ["blur-parity", "arch-package"], path)
        self.assertIn("blur-parity", pr("crates/compositor/src/background_blur.rs"))
        self.assertIn("blur-parity", pr("crates/compositor/src/runtime.rs"))
        # G-TOPLEVEL-DRAG-BROWSER, beside gtk-shell's G-TOPLEVEL-DRAG.
        for path in ("crates/compositor/src/toplevel_drag.rs", "crates/compositor/src/windows/toplevel_drag.rs"):
            self.assertIn("blur-parity", pr(path), path)
            self.assertIn("gtk-shell", pr(path), path)
        # D-TOPLEVEL-DRAG-MONITOR needs two outputs, whatever the rotation.
        for run in range(len(m.ROTATION)):
            self.assertIn("hotplug", pr("crates/compositor/src/windows/toplevel_drag.rs", run=run), run)
        self.assertIn("blur-parity", pr("crates/shell-common/src/blur_my_shell.rs"))
        self.assertIn("blur-parity", pr("crates/shell-gtk/src/resize_popup.rs"))
        self.assertIn("blur-parity", pr("crates/compositor/src/windows/resize_popup.rs"))
        # G-SHELL-BLUR-POWER-SAVER, beside gtk-shell's G-QS-POWER.
        for path in ("crates/shell-gtk/src/services.rs", "scripts/lib/tuna-service-stubs.py"):
            self.assertIn("blur-parity", pr(path, run=0), path)
            self.assertIn("gtk-shell", pr(path, run=0), path)
        # G-SHELL-BLUR-STATIC: the wallpaper's copies and the keys' feature.
        for path in ("crates/compositor/src/wallpaper.rs",
                     "crates/shell-control-schema/src/features/static_blur.rs"):
            self.assertIn("blur-parity", pr(path, run=0), path)
        # G-SHELL-BLUR-LOCK-EFFECTS: the lockscreen effects on the wire.
        lock = "crates/shell-control-schema/src/features/lock_effects.rs"
        self.assertIn("blur-parity", pr(lock, run=0), lock)
        self.assertNotIn("blur-parity", pr("crates/compositor/src/occlusion.rs", run=0))
        # The real-GTK session restore gate (#1631): its harness and pinned
        # GTK build alone, and the window session code beside the code lanes.
        for path in ("scripts/tuna-session-restore-gtk-proof", "tests/session-restore-gtk/build-gtk.sh",
                     "tests/session-restore-gtk/session-client.c"):
            self.assertEqual(pr(path), ["session-restore-gtk", "arch-package"], path)
        for path in ("scripts/tuna-session-restore-full-proof", "tests/session-restore-full/run.py",
                     "packaging/flatpak/gtk-session-restore.json",
                     "patches/gtk-session-restore/0002-Introduce-GtkRestorable.patch",
                     "patches/xdg-desktop-portal-save-restore/0002-Introduce-save-restore-portal.patch"):
            self.assertEqual(pr(path), ["session-restore-gtk", "arch-package"], path)
        self.assertIn("session-restore-gtk", pr("crates/compositor/src/xdg_session.rs"))
        self.assertIn("gtk-shell", pr("crates/compositor/src/xdg_session.rs"))
        for path in ("crates/compositor/src/app_restore.rs", "crates/compositor/src/session_manager.rs",
                     "crates/compositor/src/window_memory.rs",
                     "share/glib-2.0/schemas/org.tuna.shell.gschema.xml"):
            self.assertIn("session-restore-gtk", pr(path), path)
        self.assertNotIn("session-restore-gtk", pr("crates/compositor/src/occlusion.rs", run=0))
        # G-SESSION-RESTORE-OUTPUTS-* (#4017): the compositor's side and the
        # proof's client, which the nested proof in gtk-shell uses too.
        self.assertIn("hotplug", pr("crates/compositor/src/xdg_session.rs", run=0))
        client = pr("crates/compositor/examples/tuna-session-restore-client.rs", run=0)
        self.assertTrue({"hotplug", "gtk-shell"} <= set(client), client)
        self.assertEqual(pr("scripts/tuna-session-restore-outputs-proof"), ["hotplug"])
        self.assertEqual(pr("scripts/tuna-orca-speech-proof"), ["orca-speech"])
        # PR 4039 broke the lock screen's speech and its checks never ran it.
        for run in (0, 4):
            self.assertIn("orca-speech", pr("crates/shell-gtk/src/accessibility.rs", run=run))
        self.assertEqual(pr("scripts/lib/tuna-orca-speech.py"), ["orca-speech"])
        # The VM lane's host-side gate modules, their guest probes and V-TRAY's fixture.
        for path in ("scripts/lib/vm_app_integration.py", "scripts/lib/vm_desktop_gates.py",
                     "packaging/marlin/vm-lane/tuna-vm-desktop-gates", "scripts/lib/vm_wm_gates.py",
                     "packaging/marlin/vm-lane/tuna-vm-wm-gates"):
            self.assertIn("marlin-vm", pr(path, size=0), path)
        # The flag-on pass of the DRM pointer proofs (#1931) runs in drm-smoke
        # and hotplug, and its check in marlin-vm's integration leg.
        for lane in ("drm-smoke", "hotplug", "marlin-vm"):
            self.assertIn(lane, pr("scripts/lib/drm_hw_cursor.py", size=0), lane)
        self.assertIn("marlin-vm", pr("packaging/marlin/vm-lane/Containerfile.protocol-clients", size=0))
        self.assertIn("marlin-vm", pr("packaging/marlin/vm-lane/tuna-vm-app-integration", size=0))
        # ... and in its colour leg.
        for path in ("packaging/marlin/vm-lane/Containerfile.colour", "packaging/marlin/vm-lane/tuna-vm-colour"):
            self.assertIn("marlin-vm", pr(path, size=0), path)
        # ... and in its explicit-sync leg.
        self.assertIn("marlin-vm", pr("scripts/lib/tuna-explicit-sync-guest.py", size=0))
        # ... and in its lifecycle leg.
        self.assertIn("marlin-vm", pr("packaging/marlin/vm-lane/Containerfile.lifecycle", size=0))
        # ... and in its autotz leg.
        self.assertIn("marlin-vm", pr("packaging/marlin/vm-lane/Containerfile.autotz", size=0))
        # ... and in its suite-search leg.
        self.assertIn("marlin-vm", pr("packaging/marlin/vm-lane/Containerfile.suite-search", size=0))
        # ... and in its smartcard-unlock leg.
        self.assertIn("marlin-vm", pr("packaging/marlin/vm-lane/Containerfile.smartcard-hw-cursor", size=0))
        for path in ("runa/vm/Containerfile.smartcard", "runa/vm/drive"):
            self.assertIn("marlin-vm", pr(path), path)
        self.assertEqual(pr("scripts/lib/vm_desktop_gates.py"), ["arch-package", "marlin-vm"])
        self.assertEqual(pr("scripts/lib/vm_wm_gates.py"), ["arch-package", "marlin-vm"])
        self.assertEqual(pr("packaging/marlin/vm-lane/tuna-vm-wm-gates"),
                         ["arch-package", "marlin-image", "marlin-vm"])
        self.assertEqual(pr("scripts/lib/vm_shell_gates.py"), ["arch-package", "marlin-vm"])
        self.assertEqual(pr("scripts/lib/vm_search_gates.py"), ["arch-package", "marlin-vm"])
        self.assertEqual(pr("scripts/lib/vm_suite_search.py"), ["arch-package", "marlin-vm"])
        self.assertEqual(pr("packaging/marlin/vm-lane/tuna-vm-suite-search"),
                         ["arch-package", "marlin-image", "marlin-vm"])
        self.assertEqual(pr("scripts/lib/vm_lockdown_gates.py"), ["arch-package", "marlin-vm"])
        self.assertEqual(pr("scripts/lib/vm_input_aids.py"), ["arch-package", "marlin-vm"])
        self.assertEqual(pr("packaging/marlin/vm-lane/tuna-vm-input-aids"),
                         ["arch-package", "marlin-image", "marlin-vm"])
        self.assertEqual(pr("scripts/lib/vm_a11y_prefs.py"), ["arch-package", "marlin-vm"])
        self.assertEqual(pr("packaging/marlin/vm-lane/tuna-vm-a11y-prefs"),
                         ["arch-package", "marlin-image", "marlin-vm"])
        # G-IME's engine is also V-IME's, copied into the VM image.
        self.assertEqual(pr("scripts/lib/tuna-ibus-test-engine.py"),
                         ["journey", "gtk-shell", "arch-package", "marlin-vm"])
        self.assertEqual(pr("scripts/lib/vm_settings_probe.py"), ["arch-package", "marlin-vm"])
        self.assertEqual(pr("packaging/marlin/vm-lane/tuna-vm-settings-probe"),
                         ["arch-package", "marlin-image", "marlin-vm"])
        self.assertEqual(pr("scripts/lib/tuna-tray-item-stub.py"),
                         ["journey", "gtk-shell", "arch-package", "marlin-vm"])
        # G-FOCUS-*'s targeting is also that of the V-FOCUS-* gates.
        self.assertEqual(pr("scripts/lib/tuna-focus-points.py"),
                         ["journey", "gtk-shell", "arch-package", "marlin-vm"])
        # The goldens the nested gtk-shell proof checks are the installed V-A11Y-TREE's
        # baseline, so editing one runs both (and the core proofs a code change runs).
        for golden in ("panel", "overview", "quick-settings", "calendar"):
            lanes = pr(f"tests/a11y/{golden}.txt", size=0)
            self.assertEqual(lanes, ["desktop-proofs", "gtk-shell", "arch-package", "marlin-vm"],
                             golden)
        self.assertEqual(pr("packaging/marlin/vm-lane/tuna-vm-desktop-gates", size=0),
                         ["arch-package", "marlin-image", "marlin-vm"])
        # The GTK proof sources the top bar and dash slice; its checker is shared
        # with V-PANEL-LAYOUT in marlin-vm (#1198, #1199).
        self.assertEqual(pr("scripts/lib/tuna-panel-dash-proof.sh"), ["journey", "gtk-shell"])
        self.assertEqual(pr("scripts/lib/tuna-panel-dash-check.py"), ["gtk-shell", "arch-package", "marlin-vm"])
        # vm_desktop_gates.py loads the Night Light pixel checker for V-NIGHT-LIGHT;
        # only the nested proof sources the shell slice (#1204).
        self.assertEqual(pr("scripts/lib/tuna-night-light-proof.sh"), ["journey", "gtk-shell"])
        self.assertEqual(pr("scripts/lib/tuna-night-light-pixels.py"),
                         ["journey", "gtk-shell", "arch-package", "marlin-vm"])
        # The GTK proof part runs the menu close pixel check (G-TRANSIENT-CLOSE-CLOCK).
        self.assertEqual(pr("scripts/lib/tuna-menu-close-pixels.py"), ["journey", "gtk-shell"])
        # The guest's /usr/libexec/tuna-datetime-proof (G-DATETIME-*).
        self.assertEqual(pr("scripts/lib/tuna-datetime-proof.py"),
                         ["arch-package", "marlin-image", "marlin-vm"])
        # The hotplug storm left NO_LANE when ci.yml began running it (#203).
        self.assertEqual(pr("scripts/tuna-hotplug-stress"), ["hotplug"])
        self.assertEqual(pr("scripts/lib/tuna_process_metrics.py"), ["hotplug"])
        # H-CAST-REMOVED's wait for the portal backend's display state.
        self.assertEqual(pr("scripts/lib/tuna_display_state_watch.py"), ["hotplug"])
        self.assertEqual(pr("scripts/tests/test_display_state_watch.py"), ["hotplug"])
        # H-TABLET-CYCLE's oracle (#1262).
        self.assertEqual(pr("scripts/lib/tuna_tablet_cycle.py"), ["hotplug"])
        self.assertEqual(pr("scripts/tests/test_tablet_cycle.py"), ["hotplug"])

    def test_hotplug_code_always_runs_the_hotplug_lane_beside_the_code_lanes(self):
        # #203: window re-homing, lock surfaces on new outputs, colord
        # devices and casts across connector hotplug have no nested proof;
        # a change to them must not wait for the rotation to reach hotplug.
        for path in ("crates/compositor/src/drm.rs", "crates/compositor/src/drm/libinput.rs",
                     "crates/compositor/src/windows.rs", "crates/compositor/src/color_manager.rs",
                     "crates/compositor/src/color_manager/tests.rs",
                     "crates/compositor/src/session_lock.rs", "crates/compositor/src/screencast.rs",
                     "crates/compositor/src/mutter.rs", "crates/compositor/src/mutter/remote_bus_tests.rs",
                     "crates/compositor/src/runtime/display.rs", "crates/shell-gtk/src/lock.rs"):
            for run in range(len(m.ROTATION)):
                with self.subTest(path=path, run=run):
                    lanes = pr(path, run=run)
                    self.assertIn("hotplug", lanes)
                    if path.startswith(COLOUR_SOURCES):
                        # Colour inputs run their native and capture
                        # consumers instead of the rotation (P-DS-03).
                        self.assertTrue(set(COLOUR_LANES) <= set(lanes))
                    else:
                        self.assertTrue(set(m.CORE + m.rotation(run, 2)) <= set(lanes))
        # V-PORTAL52-SCREENCAST (#1636): only portal-security casts through
        # xdg-desktop-portal-gnome 52.
        for path in ("crates/compositor/src/mutter.rs", "crates/compositor/src/screencast.rs",
                     "scripts/lib/tuna-portal-capture-client.py", "scripts/lib/tuna-pipewire-dump.py"):
            for run in range(len(m.ROTATION)):
                with self.subTest(path=path, run=run):
                    lanes = pr(path, run=run)
                    self.assertTrue({"portal-security", "gtk-shell", "arch-package"} <= set(lanes))
        # R-EIS-REFRESH, R-EIS-MODIFIERS (#590): only remote-security drives a
        # genuine portal's libei connection through a keymap or lock change.
        for run in range(len(m.ROTATION)):
            with self.subTest(run=run):
                lanes = pr("crates/compositor/src/mutter/remote_eis.rs", run=run)
                self.assertTrue({"remote-security", "hotplug", "arch-package"} <= set(lanes))
        # R-REMOTE-LOCKSTATE (#590): only remote-security asks a live portal
        # session for its lock state.
        for run in range(len(m.ROTATION)):
            with self.subTest(run=run):
                lanes = pr("crates/compositor/src/mutter/remote_desktop.rs", run=run)
                self.assertTrue({"remote-security", "hotplug", "arch-package"} <= set(lanes))
        # R-REMOTE-KEYMAP (#590): the session keymap members, on the bus
        # and on the seat.
        for path in ("crates/compositor/src/mutter/remote_keymap.rs",
                     "crates/compositor/src/windows/remote_keymap.rs"):
            for run in range(len(m.ROTATION)):
                with self.subTest(path=path, run=run):
                    self.assertTrue({"remote-security", "arch-package"} <= set(pr(path, run=run)))
        # V-STOCK-SOUND-* (#1733, #2365, #2441): only portal-security drives
        # stock Settings' Sound panel; the sources keep the lanes they had.
        for path in ("crates/shell-common/src/audio_state.rs", "crates/shell-common/src/sound_feedback.rs",
                     "crates/compositor/src/bell.rs", "scripts/lib/tuna-stock-sound-proof.py",
                     "scripts/lib/tuna_stock_sound.py"):
            for run in range(len(m.ROTATION)):
                with self.subTest(path=path, run=run):
                    self.assertTrue({"portal-security", "arch-package", *m.CORE, *m.rotation(run, 2)}
                                    <= set(pr(path, run=run)))
        for path in ("tests/portal-reference/sound-run.sh", "tests/portal-reference/journey-report.sh"):
            self.assertIn("portal-security", pr(path))
        # V-STOCK-SCREEN-READER (#352): only portal-security turns Orca on in
        # stock Settings; the reader's source keeps the lanes it had.
        for path in ("crates/compositor/src/orca.rs", "scripts/lib/tuna-stock-screen-reader-proof.py"):
            for run in range(len(m.ROTATION)):
                with self.subTest(path=path, run=run):
                    self.assertTrue({"portal-security", "arch-package", *m.CORE, *m.rotation(run, 2)}
                                    <= set(pr(path, run=run)))
        self.assertIn("portal-security", pr("tests/portal-reference/screen-reader-run.sh"))
        # V-STOCK-CUSTOM-SHORTCUTS (#346): only portal-security has stock
        # Settings capture a chord; the consent keeps the lanes it had.
        for path in ("crates/shell-common/src/shortcut_consent.rs",
                     "crates/shell-agents/src/shortcut_consent.rs",
                     "scripts/lib/tuna-stock-custom-shortcuts-proof.py"):
            for run in range(len(m.ROTATION)):
                with self.subTest(path=path, run=run):
                    self.assertTrue({"portal-security", "arch-package", *m.CORE, *m.rotation(run, 2)}
                                    <= set(pr(path, run=run)))
        self.assertIn("portal-security", pr("tests/portal-reference/custom-shortcuts-run.sh"))
        # Control: other shell code reaches it only by rotation.
        self.assertNotIn("portal-security", pr("crates/shell-common/src/audio_devices.rs", run=0))
        # Control: other compositor code reaches hotplug only by rotation.
        self.assertNotIn("hotplug", pr("crates/compositor/src/lib.rs", run=0))
        self.assertIn("hotplug", m.ROTATION)

    def test_core_source_and_transport_always_select_vm_with_original_producer(self):
        for path in ('scripts/lib/core_apps.py', 'scripts/lib/core_apps_system.py',
                     'scripts/lib/vm_native_desktop.py', 'scripts/lib/vm_guest_agent.py',
                     'scripts/tuna-vm-strip-image'):
            for run in (0, 4, 19):
                with self.subTest(path=path, run=run):
                    self.assertEqual(pr(path, run=run), ['arch-package', 'marlin-vm'])

    def test_touch_fixtures_run_drm_smoke_without_rotation(self):
        # P-DS-04's emulated devices and settings are D-TOUCH/D-ORIENT's
        # alone: an edit runs that lane (plus its qualification closure, the
        # native colour consumer: NEEDS marlin-vm, which needs arch-package),
        # not gtk-shell plus a rotation.
        for path in ("scripts/lib/tuna-uinput-touchscreen.py", "scripts/lib/tuna-touch-client.py",
                     "tests/settings/gnome51-peripherals-touchscreen.gschema.xml"):
            for run in range(len(m.ROTATION)):
                self.assertEqual(pr(path, run=run), ["drm-smoke", "arch-package", "marlin-vm"],
                                 (path, run))
        # The mock sensor proxy also serves G-AUTOBRIGHT-* (#1723): its light
        # sensor runs the gtk-shell lane too, still without a rotation.
        for run in range(len(m.ROTATION)):
            self.assertEqual(pr("scripts/lib/tuna-mock-sensor-proxy.py", run=run),
                             ["drm-smoke", "gtk-shell", "arch-package", "marlin-vm"], run)

    def test_protocol_gate_inputs_run_the_gtk_shell_proof(self):
        # The Mutter 51 protocol gates (--protocols-only) and G-WAYLAND-INFO
        # run in the gtk-shell job: their client and references select it.
        for run in range(len(m.ROTATION)):
            for path in ("crates/compositor/examples/protocol-probe.rs",
                         "tests/protocols/gnome51-globals.tsv",
                         "tests/protocols/marlin-gnome51-globals.tsv"):
                self.assertIn("gtk-shell", pr(path, run=run), (path, run))

    def test_the_native_protocol_gate_inputs_run_the_vm_lane_too(self):
        # V-WAYLAND-INFO compares the installed session with the native list.
        for run in range(len(m.ROTATION)):
            self.assertEqual(pr("tests/protocols/gnome51-wayland-info.txt", run=run), ["gtk-shell"], run)
            for path in ("scripts/tuna-wayland-info-compare", "tests/protocols/marlin-gnome51-globals.tsv",
                         "tests/protocols/marlin-gnome-wayland-info.txt"):
                lanes = pr(path, run=run)
                self.assertIn("gtk-shell", lanes, (path, run))
                self.assertIn("marlin-vm", lanes, (path, run))

    def test_input_panel_gate_inputs_run_the_gtk_shell_proof(self):
        # G-OSK-INPUT-PANEL (--protocols-only) drives text-input v3 version
        # 2 into the shell's keyboard: the compositor's tracking, the wire,
        # the shell's keyboard and Smithay's text-input select gtk-shell.
        for run in range(len(m.ROTATION)):
            for path in ("crates/compositor/src/osk.rs",
                         "crates/shell-control-schema/src/lib.rs",
                         "crates/shell-gtk/src/osk_model.rs",
                         "third-party/smithay/src/wayland/text_input/text_input_handle.rs"):
                self.assertIn("gtk-shell", pr(path, run=run), (path, run))

    def test_vm_legs_follow_the_event(self):
        def legs(event):
            return [leg["artifact"] for leg in m.vm_matrix(event)["include"]]
        primary = ["marlin-vm", "marlin-vm-integration", "marlin-vm-autotz", "marlin-vm-smartcard",
                   "native-colour", "native-explicit-sync", "marlin-vm-runa", "marlin-vm-smartcard-runa"]
        # The primary lifecycle leg carries the V-ORCA-* gates the ledger
        # cites, so a pull request running parity-ledger adds no leg; the
        # references stay off pull requests.
        self.assertEqual(legs("pull_request"), primary)
        full = primary + ["native-gnome51-reference", "native-tuna-reference"]
        for event in ("push", "merge_group"):
            self.assertEqual(legs(event), full)
        # The report-only FlatPark suite search (#1756) downloads from
        # FlatPark and Flathub: nothing that merges or lands waits for it.
        for event in ("schedule", "workflow_dispatch"):
            self.assertEqual(legs(event), full + ["marlin-vm-suite-search"])
        self.assertFalse(any("orca" in leg for event in ("pull_request", "push")
                             for leg in m.vm_matrix(event)["include"]))

    def test_cli_prints_lanes_vm_matrix_and_core_apps(self):
        def run(*argv):
            out = subprocess.run([str(ROOT / "scripts/ci-select-lanes"), *argv], check=True,
                                 capture_output=True, text=True, cwd=ROOT).stdout.splitlines()
            self.assertEqual([line.split("=", 1)[0] for line in out], ["lanes", "vm_matrix", "core_apps"])
            return [json.loads(line.split("=", 1)[1]) for line in out]
        # A draft pull request runs no lane and no Core consumer.
        lanes, matrix, core = run("--event", "pull_request", "--draft")
        self.assertEqual((lanes, matrix, core), ([], m.vm_matrix("pull_request"), False))
        lanes, matrix, core = run("--event", "schedule")
        battery = [lane for lane in m.LANES if lane not in m.MERGE_QUEUE]
        self.assertEqual((lanes, matrix, core), (battery, m.vm_matrix("schedule"), True))
        # push runs the same lanes without the Core consumer (tuna-desktop#1881).
        lanes, matrix, core = run("--event", "push")
        self.assertEqual((lanes, matrix, core), (battery, m.vm_matrix("push"), False))
        # The merge queue's fast battery has no marlin-vm, so no Core consumer.
        lanes, _, core = run("--event", "push", "--push-battery", "light")
        self.assertEqual((lanes, core), (["gtk-shell-smoke"], False))
        lanes, _, core = run("--event", "merge_group")
        self.assertEqual((lanes, core), (["gtk-shell-smoke"], False))

    def test_a_core_apps_only_dispatch_selects_the_core_consumer_alone(self):
        def run(*argv):
            return subprocess.run([str(ROOT / "scripts/ci-select-lanes"), *argv], capture_output=True,
                                  text=True, cwd=ROOT, env={"PATH": os.environ["PATH"]})

        def outputs(result):
            self.assertEqual(result.returncode, 0, result.stderr)
            return {key: json.loads(value) for key, value in
                    (line.split("=", 1) for line in result.stdout.splitlines())}
        narrow = run("--event", "workflow_dispatch", "--core-apps-only")
        # An empty matrix is a workflow error even for a skipped job's need.
        self.assertEqual(outputs(narrow), {"lanes": ["arch-package", "marlin-vm"], "core_apps": True,
                                           "vm_matrix": m.vm_matrix("workflow_dispatch")})
        self.assertTrue(m.vm_matrix("workflow_dispatch")["include"])
        self.assertIn("reason: workflow_dispatch: core_apps_only", narrow.stderr)
        # Without the flag a dispatch is still the full measurement.
        self.assertEqual(outputs(run("--event", "workflow_dispatch")),
                         {"lanes": [lane for lane in m.LANES if lane not in m.MERGE_QUEUE], "core_apps": True,
                          "vm_matrix": m.vm_matrix("workflow_dispatch")})
        for event in ("push", "schedule", "pull_request", "merge_group"):
            with self.subTest(event=event):
                refused = run("--event", event, "--core-apps-only")
                self.assertEqual((refused.returncode, refused.stdout), (2, ""))
                self.assertIn("--core-apps-only needs the event workflow_dispatch", refused.stderr)

    def test_a_sound_gates_only_dispatch_selects_the_lifecycle_leg_alone(self):
        def run(*argv):
            return subprocess.run([str(ROOT / "scripts/ci-select-lanes"), *argv], capture_output=True,
                                  text=True, cwd=ROOT, env={"PATH": os.environ["PATH"]})
        narrow = run("--event", "workflow_dispatch", "--sound-gates-only")
        self.assertEqual(narrow.returncode, 0, narrow.stderr)
        self.assertEqual({key: json.loads(value) for key, value in
                          (line.split("=", 1) for line in narrow.stdout.splitlines())},
                         {"lanes": ["arch-package", "marlin-vm"], "core_apps": False,
                          "vm_matrix": {"include": [{"profile": "lifecycle", "artifact": "marlin-vm"}]}})
        self.assertIn("reason: workflow_dispatch: sound_gates_only", narrow.stderr)
        for event in ("push", "schedule", "pull_request", "merge_group"):
            with self.subTest(event=event):
                refused = run("--event", event, "--sound-gates-only")
                self.assertEqual((refused.returncode, refused.stdout), (2, ""))
                self.assertIn("--sound-gates-only needs the event workflow_dispatch", refused.stderr)
        both = run("--event", "workflow_dispatch", "--sound-gates-only", "--core-apps-only")
        self.assertEqual((both.returncode, both.stdout), (2, ""))
        self.assertIn("not allowed with argument", both.stderr)

    def test_greeter_code_and_fixtures_always_run_its_orca_gate(self):
        # G-GREETER-ORCA runs only in orca-speech (--orca-only), a rotated
        # lane: a change to what it proves must select it on every run.
        for run in range(len(m.ROTATION)):
            for path in ("crates/greeter/src/a11y.rs", "crates/greeter/src/control.rs",
                         "crates/greeter/Cargo.toml",
                         "crates/compositor/src/login_services.rs"):
                with self.subTest(path=path, run=run):
                    self.assertEqual(pr(path, run=run, size=0),
                                     ["desktop-proofs", "gtk-shell", "orca-speech"])
                    self.assertIn("orca-speech", pr(path, run=run))
            with self.subTest(run=run):
                self.assertEqual(pr("scripts/lib/org.gnome.login-screen.gschema.xml", run=run),
                                 ["journey", "gtk-shell", "orca-speech"])
                self.assertEqual(pr("scripts/lib/tuna-a11y-dump.py", run=run),
                                 ["journey", "desktop-proofs", "gtk-shell", "orca-speech"])
        # The rest of the compositor keeps the code rule.
        self.assertNotIn("orca-speech", pr("crates/compositor/src/lib.rs", run=0, size=0))

    def test_the_closed_panel_menu_handback_always_runs_the_speech_proof(self):
        # G-ORCA-SPEECH-PANEL-INACTIVE is its only end-to-end proof.
        for run in range(len(m.ROTATION)):
            with self.subTest(run=run):
                self.assertIn("orca-speech", pr("crates/compositor/src/popup_focus.rs", run=run, size=0))

    def test_the_search_announcement_always_runs_the_speech_proof(self):
        # G-ORCA-SPEECH-SEARCH is the only end-to-end proof that the default
        # result is spoken: search_nav.rs decides it, overview.rs feeds it.
        for path in ("crates/shell-gtk/src/search_nav.rs", "crates/shell-gtk/src/overview.rs"):
            for run in range(len(m.ROTATION)):
                with self.subTest(path=path, run=run):
                    self.assertIn("orca-speech", pr(path, run=run, size=0))

    def test_the_spoken_dialogs_always_run_the_speech_proof(self):
        # G-ORCA-SPEECH-DIALOG and -SECRET; the code rule's lanes stay.
        for name in ("run_dialog", "power", "keyring_dialog"):
            for run in range(len(m.ROTATION)):
                with self.subTest(name=name, run=run):
                    lanes = pr(f"crates/shell-gtk/src/{name}.rs", run=run, size=0)
                    self.assertEqual(lanes, ["desktop-proofs", "gtk-shell", "orca-speech"])

    def test_the_shared_agents_crate_always_runs_the_keyring_gates(self):
        # G-KEYRING-*: gtk-shell and journey drive the prompter that lives
        # there, orca-speech reads its dialog.
        for path in ("crates/shell-agents/src/keyring_prompter.rs",
                     "crates/shell-agents/src/secret.rs",
                     "crates/shell-agents/Cargo.toml"):
            for run in range(len(m.ROTATION)):
                with self.subTest(path=path, run=run):
                    lanes = pr(path, run=run, size=0)
                    self.assertEqual(lanes, ["journey", "desktop-proofs", "gtk-shell",
                                             "orca-speech"])

    def test_the_panel_clocks_text_always_runs_the_speech_proof(self):
        # G-ORCA-SPEECH-CLOCK is the only proof that the time is spoken.
        for run in range(len(m.ROTATION)):
            with self.subTest(run=run):
                self.assertIn("orca-speech", pr("crates/shell-gtk/src/panel_clock.rs", run=run, size=0))

    def test_gdm_reauthentication_always_runs_the_vm_lifecycle(self):
        # V-LOCK-FAILLOCK is the only gate that runs it against GDM itself;
        # a change never waits for the round-robin to pick marlin-vm.
        for path in ("crates/compositor/src/gdm_reauth.rs", "crates/gdm/src/lib.rs",
                     "crates/gdm/Cargo.toml"):
            for run in range(len(m.ROTATION)):
                with self.subTest(path=path, run=run):
                    self.assertEqual(pr(path, run=run),
                                     ["desktop-proofs", "gtk-shell",
                                      "arch-package", "marlin-vm"])
        self.assertIn("marlin-vm", pr("crates/compositor/src/gdm_reauth.rs",
                                      "crates/compositor/src/lib.rs", run=0))

    def test_the_login_screen_saver_always_runs_the_greeter_lanes_and_the_vm_lifecycle(self):
        # Its 25 s stall only showed in marlin-vm's real GDM session
        # (V-LOGOUT); the greeter proof checks its answers.
        for run in range(len(m.ROTATION)):
            with self.subTest(run=run):
                self.assertEqual(pr("crates/compositor/src/login_screen_saver.rs", run=run, size=0),
                                 ["journey", "desktop-proofs", "gtk-shell", "orca-speech",
                                  "arch-package", "marlin-vm"])


    def test_colour_inputs_require_native_and_capture_consumers_without_rotation(self):
        for path in ("crates/compositor/src/color_management.rs",
                     "crates/compositor/src/color_render/raw.rs",
                     "crates/compositor/src/drm/color.rs",
                     "crates/compositor/src/screencast.rs",
                     "crates/compositor/src/screenshot.rs",
                     "crates/compositor/examples/tuna-color-cast-client.rs",
                     # The D-COLOR-ICC / D-COLOR-FEEDBACK client and consumer.
                     "crates/compositor/examples/tuna-color-pixel-client.rs",
                     "scripts/lib/tuna-color-capture-shell.py",
                     "crates/compositor/tests/color_management.rs",
                     "scripts/tuna-color-capture-proof"):
            # Hotplug-proven colour sources also run hotplug (CODE_OWNED).
            hotplug = ["hotplug"] if path in ("crates/compositor/src/drm/color.rs",
                                              "crates/compositor/src/screencast.rs") else []
            # and a cast the GNOME 52 portal gate, a screenshot the
            # interactive one.
            portal = ["portal-security"] if path in ("crates/compositor/src/screencast.rs",
                                                     "crates/compositor/src/screenshot.rs") else []
            self.assertEqual(pr(path, size=0),
                             ["drm-smoke", *hotplug, "gtk-shell", *portal, "arch-package", "marlin-vm"], path)
        for path in ("scripts/tuna-color-gnome-reference-ci",
                     "tests/color-hdr-vkms/tuna_hdr_vkms.c",
                     "tests/color-dmabuf/r8-import.c"):
            selected = set(pr(path, size=0))
            self.assertTrue({'drm-smoke', 'marlin-vm', 'arch-package'} <= selected, path)

    def test_native_colour_payload_always_requires_the_existing_vm_producer(self):
        for path in ("scripts/tuna-colour-build", "scripts/lib/colour_vm.py"):
            for run in (0, 4, 19):
                self.assertEqual(pr(path, run=run, size=0), ["arch-package", "marlin-vm"], path)
        self.assertEqual(pr("packaging/marlin/vm-lane/tuna-vm-colour", size=0),
                         ["arch-package", "marlin-image", "marlin-vm"])

    def test_transition_policy_and_suite_always_run_journey(self):
        for path in ('scripts/lib/transition-package-policy.py',
                     'scripts/lib/transition-package-policy-tests.py'):
            for run in (0, 4, 19):
                with self.subTest(path=path, run=run):
                    self.assertEqual(pr(path, run=run), ['journey'])

    def test_legacy_lifecycle_and_native_pam_helper_always_run_journey(self):
        for path in ('scripts/lib/legacy-upgrade-lifecycle-tests.py',
                     'scripts/lib/legacy-upgrade-pam-probe.c',
                     'scripts/lib/legacy-upgrade-evidence.py',
                     'scripts/lib/legacy-upgrade-evidence-tests.py'):
            for run in (0, 4, 19):
                with self.subTest(path=path, run=run):
                    self.assertEqual(pr(path, run=run), ['journey'])

    def test_transition_assets_run_every_package_consumer_without_rotation(self):
        # tuna-rename: keep-begin
        for path in ('share/compat/wayland-sessions/roost.desktop',
                     'share/compat/pam.d/roost-lock'):
            self.assertEqual(pr(path, run=9), [
                'journey', 'portal-security', 'remote-security', 'niri-parity',
                'arch-package', 'marlin-image', 'marlin-vm'], path)
        # tuna-rename: keep-end

    def test_shipped_pam_conffile_always_runs_journey_and_package_consumers(self):
        # /etc/pam.d/tuna-lock is a dpkg conffile and an Arch backup file:
        # any byte change prompts upgraders, which only journey's disposable
        # Debian lifecycle catches (#899 changed it in a run whose rotation
        # skipped journey and turned it red for every later PR).
        for run in range(len(m.ROTATION)):
            with self.subTest(run=run):
                self.assertEqual(pr("share/pam.d/tuna-lock", run=run), [
                    'journey', 'desktop-proofs', 'gtk-shell',
                    'portal-security', 'remote-security', 'niri-parity', 'arch-package',
                    'marlin-image', 'marlin-vm'])
        # Control: other shipped runtime data still rotates journey.
        self.assertNotIn('journey', pr("share/applications/tuna-settings.desktop", run=1))

    def test_shipped_login_screen_always_runs_journey_and_package_consumers(self):
        # #1164: both packages and the images ship the greeter's user unit
        # and its inactive gnome-login drop-in; journey checks the installed
        # layout, the images copy the drop-in into place.
        for path in ("share/systemd/user/tuna-greeter.service",
                     "share/greeter/gnome-login.session.conf"):
            for run in range(len(m.ROTATION)):
                with self.subTest(path=path, run=run):
                    self.assertEqual(pr(path, run=run), [
                        'journey', 'desktop-proofs', 'gtk-shell',
                        'portal-security', 'remote-security', 'niri-parity', 'arch-package',
                        'marlin-image', 'marlin-vm'])
        # Control: the session target beside it still rotates journey.
        self.assertNotIn('journey', pr("share/systemd/user/tuna-session.target", run=1))

    def test_the_attended_help_network_proof_runs_desktop_proofs(self):
        # #1825: G-ASSIST-NET-* run in desktop-proofs.
        for path in ("scripts/tuna-assist-net-proof",
                     "scripts/lib/tuna_assist_net_capture.py",
                     "scripts/tests/test_assist_net_capture.py",
                     "crates/assisted/examples/assist-net-proof-side.rs"):
            for run in range(len(m.ROTATION)):
                with self.subTest(path=path, run=run):
                    self.assertIn("desktop-proofs", pr(path, run=run))

    def test_the_two_nat_attended_help_proof_runs_desktop_proofs(self):
        # #1825: G-ASSIST-INTERNET-NAT runs in desktop-proofs, and needs no
        # other lane.
        for run in range(len(m.ROTATION)):
            with self.subTest(run=run):
                self.assertEqual(
                    pr("scripts/tuna-assist-internet-nat-proof", run=run),
                    ["desktop-proofs"])

    def test_the_joined_attended_help_proof_runs_desktop_proofs(self):
        # #1825: G-ASSIST-APPS-JOINED runs in desktop-proofs, and loads the
        # viewer proof.
        for path in ("scripts/tuna-assist-apps-proof",
                     "scripts/tuna-assist-viewer-proof"):
            for run in range(len(m.ROTATION)):
                with self.subTest(path=path, run=run):
                    self.assertIn("desktop-proofs", pr(path, run=run))

    def test_the_nextcloud_share_probe_runs_only_desktop_proofs(self):
        # #3176: G-CLOUDDRIVE-NEXTCLOUD-SHARES runs in desktop-proofs.
        for run in range(len(m.ROTATION)):
            with self.subTest(run=run):
                lanes = pr("scripts/tuna-nextcloud-share-probe", run=run)
                self.assertCountEqual(lanes, pr("scripts/tuna-identity-live-proof", run=run))

    def test_clouddrive_runs_the_lanes_that_prove_its_contract_and_package(self):
        # #1977: G-CLOUDDRIVE-* run in desktop-proofs; the packages ship the
        # binary and its user unit, which journey and arch-package check
        # (G-CLOUDDRIVE-DEB).
        for path in ("crates/clouddrive/src/drive.rs",
                     "crates/clouddrive/src/main.rs",
                     "crates/clouddrive/tests/contract.rs",
                     "share/systemd/user/tuna-clouddrive.service",
                     "share/gnome-shell/search-providers/org.tuna.CloudDrive.search-provider.ini",
                     "share/applications/org.tuna.CloudDrive.desktop",
                     "share/applications/org.tuna.CloudDrive.Open.desktop",
                     "share/mime/packages/org.tuna.CloudDrive.xml"):
            for run in range(len(m.ROTATION)):
                with self.subTest(path=path, run=run):
                    lanes = pr(path, run=run)
                    for lane in ('journey', 'arch-package', 'desktop-proofs'):
                        self.assertIn(lane, lanes)
                    self.assertNotIn('gtk-shell', lanes)

    def test_the_clouddrive_example_drop_in_runs_the_lanes_that_ship_and_test_it(self):
        # #1977, 3f: the packages ship it as documentation, and the cargo test
        # that parses it is a desktop-proofs gate (G-CLOUDDRIVE-MOUNT-DEB).
        path = "share/systemd/user/tuna-clouddrive.service.d-example/placeholders.conf"
        for run in range(len(m.ROTATION)):
            with self.subTest(run=run):
                lanes = pr(path, run=run)
                for lane in ('journey', 'arch-package', 'aur-package', 'fedora-package',
                             'desktop-proofs'):
                    self.assertIn(lane, lanes)
                self.assertNotIn('gtk-shell', lanes)

    def test_the_share_prompts_isolation_gate_runs_in_orca_speech(self):
        # #3175: G-CLOUDDRIVE-SHARE-PROMPT-ISOLATION needs a bus with
        # ProcessFD, so it runs on orca-speech's Ubuntu 26.04 runner.
        for path in ("crates/shell-gtk/src/share_prompter.rs",
                     "crates/shell-common/src/share_prompter/service.rs",
                     "crates/shell-host/src/share_prompt.rs",
                     "crates/shell-host/src/share_prompt/caller.rs",
                     "scripts/lib/tuna-share-prompt-isolation-proof.sh",
                     "scripts/lib/tuna-share-prompt-a11y.py",
                     "scripts/lib/tuna-clouddrive-stub.py",
                     "scripts/lib/tuna-service-stubs.py"):
            for run in range(len(m.ROTATION)):
                with self.subTest(path=path, run=run):
                    self.assertIn("orca-speech", pr(path, run=run))

    def test_the_share_prompts_confirm_gate_runs_in_drm_smoke(self):
        # #3383: G-CLOUDDRIVE-SHARE-PROMPT-CONFIRM needs a compositor on the
        # DRM backend, which drm-smoke runs on vkms.
        for path in ("scripts/tuna-share-confirm-proof",
                     "crates/clouddrive/tests/shell_prompter.rs",
                     "crates/clouddrive/tests/support/webdav.rs",
                     "crates/clouddrive/src/service.rs",
                     "crates/clouddrive/src/service/confirm.rs",
                     "crates/clouddrive/src/drive/share/send.rs",
                     "crates/clouddrive/src/drive/outcome.rs",
                     "crates/clouddrive/src/drive.rs",
                     "crates/clouddrive/src/engine.rs",
                     "crates/clouddrive/src/webdav.rs",
                     "crates/shell-gtk/src/share_prompter.rs",
                     "crates/shell-host/src/share_prompt.rs",
                     "crates/shell-host/src/share_prompt/caller.rs",
                     "crates/compositor/src/shell_identity_dbus.rs",
                     "scripts/lib/tuna-uinput-keyboard.py",
                     "scripts/lib/tuna-service-stubs.py"):
            for run in range(len(m.ROTATION)):
                with self.subTest(path=path, run=run):
                    self.assertIn("drm-smoke", pr(path, run=run))

    def test_the_share_prompts_service_gate_runs_in_orca_speech(self):
        # #3088: G-CLOUDDRIVE-SHARE-PROMPT-SERVICE runs the built service
        # with the shell's prompter, in the isolation gate's slice.
        for path in ("crates/clouddrive/src/service/confirm.rs",
                     "crates/clouddrive/src/drive/share.rs",
                     "crates/clouddrive/Cargo.toml",
                     "crates/clouddrive/examples/share-prompt-server.rs",
                     "crates/clouddrive/tests/support/webdav.rs",
                     "scripts/lib/tuna-share-identity-stub.py"):
            for run in range(len(m.ROTATION)):
                with self.subTest(path=path, run=run):
                    self.assertIn("orca-speech", pr(path, run=run))

    def test_the_share_prompts_drm_gate_runs_in_drm_smoke(self):
        # #3088: G-CLOUDDRIVE-SHARE-PROMPT-DRM answers the real prompter from
        # host input, with the real compositor, on vkms.
        for path in ("crates/clouddrive/src/service/confirm.rs",
                     "crates/clouddrive/examples/share-prompt-server.rs",
                     "crates/shell-gtk/src/share_prompter.rs",
                     "crates/shell-host/src/share_prompt.rs",
                     "crates/shell-host/src/share_prompt/caller.rs",
                     "crates/compositor/src/shell_identity_dbus.rs",
                     "scripts/tuna-share-prompt-drm-proof",
                     "scripts/lib/tuna-share-prompt-isolation-proof.sh",
                     "scripts/lib/tuna-share-prompt-a11y.py",
                     "scripts/lib/tuna-uinput-keyboard.py",
                     "scripts/lib/tuna-service-stubs.py"):
            for run in range(len(m.ROTATION)):
                with self.subTest(path=path, run=run):
                    self.assertIn("drm-smoke", pr(path, run=run))

    def test_the_clouddrive_files_plugin_runs_the_lane_that_proves_it(self):
        # #1979: G-CLOUDDRIVE-FILES-MENU runs in desktop-proofs, beside the
        # lanes every Nautilus plugin selects.
        plugins = "share/nautilus-python/extensions/"
        others = pr(plugins + "other.py")
        self.assertNotIn('desktop-proofs', others)
        for run in range(len(m.ROTATION)):
            with self.subTest(run=run):
                self.assertCountEqual(pr(plugins + "tuna-clouddrive.py", run=run),
                                      [*others, 'desktop-proofs'])
        # Beside check, journey runs its unit tests on the .deb's copy.
        self.assertEqual(pr("scripts/tests/test_nautilus_clouddrive.py"), ['journey'])

    def test_assist_runs_the_lane_that_proves_its_contract(self):
        # #1825: G-ASSIST-* run in desktop-proofs; nothing installs the
        # library, so no other lane sees it.
        # G-ASSIST-LAN-* (ADR 0023 step 3a) run there too.
        for path in ("crates/assist/src/invitation.rs",
                     "crates/assist/tests/contract.rs",
                     "crates/assisted/src/host.rs",
                     "crates/assisted/tests/contract.rs"):
            for run in range(len(m.ROTATION)):
                with self.subTest(path=path, run=run):
                    self.assertIn('desktop-proofs', pr(path, run=run))
                    self.assertNotIn('gtk-shell', pr(path, run=run))
        # #4014: G-RESTORE-TRANSFER and G-RESTORE-ASSIST.
        for path in ("crates/transfer-app/src/restore.rs", "crates/assist-app/src/main.rs"):
            for run in range(len(m.ROTATION)):
                with self.subTest(path=path, run=run):
                    self.assertIn('session-restore-gtk', pr(path, run=run))

    def test_the_assist_host_app_runs_the_lanes_that_prove_and_package_it(self):
        # #1825, ADR 0028 step 5: G-ASSIST-HOST-APP-LOGIC runs in
        # desktop-proofs, the G-ASSIST-HOST-APP journey in gtk-shell, and the
        # packages build and install the app.
        for path in ("crates/assist-app/src/model.rs",
                     "crates/assist-app/src/ui.rs",
                     "crates/assist-app/tests/delay.rs"):
            for run in range(len(m.ROTATION)):
                with self.subTest(path=path, run=run):
                    lanes = pr(path, run=run)
                    for lane in ('journey', 'arch-package', 'desktop-proofs', 'gtk-shell'):
                        self.assertIn(lane, lanes)
        for run in range(len(m.ROTATION)):
            with self.subTest(run=run):
                self.assertIn('gtk-shell', pr("scripts/tuna-assist-host-app-proof", run=run))
                self.assertIn('gtk-shell', pr("scripts/tuna-assist-viewer-proof", run=run))
                entry = pr("share/applications/org.tunaos.AssistApp.desktop", run=run)
                self.assertIn('journey', entry)
                self.assertIn('arch-package', entry)

    def test_the_transfer_app_runs_the_lanes_that_prove_and_package_it(self):
        # #3569: G-TRANSFER-LIST and G-TRANSFER-APP, and the packages install it.
        for path in ("crates/transfer-list/src/format.rs", "crates/transfer-app/src/ui.rs",
                     "share/applications/org.tunaos.TransferApp.desktop",
                     "share/icons/hicolor/scalable/apps/org.tunaos.TransferApp.svg"):
            for run in range(len(m.ROTATION)):
                with self.subTest(path=path, run=run):
                    lanes = pr(path, run=run)
                    self.assertIn('journey', lanes)
                    self.assertIn('arch-package', lanes)
        for path in ("crates/transfer-list/src/format.rs", "crates/transfer-app/src/ui.rs",
                     "crates/transfer-app/tests/window.rs", "scripts/tuna-transfer-list-proof"):
            for run in range(len(m.ROTATION)):
                with self.subTest(path=path, run=run):
                    self.assertIn('desktop-proofs', pr(path, run=run))
                    self.assertNotIn('gtk-shell', pr(path, run=run))

    def test_assist_runs_the_lane_that_asks_the_real_portal(self):
        # #1825, ADR 0028 step 3: G-ASSIST-CONSENT runs in portal-security.
        for path in ("crates/assisted/src/portal.rs",
                     "crates/assisted/examples/assist-net-proof-side.rs",
                     "scripts/lib/tuna-assist-consent-proof.py",
                     "scripts/lib/tuna-assist-consent-proof-tests.py",
                     "tests/portal-reference/assist-consent-run.sh",
                     "tests/portal-reference/assist-control-run.sh"):
            for run in range(len(m.ROTATION)):
                with self.subTest(path=path, run=run):
                    self.assertIn('portal-security', pr(path, run=run))

    def test_the_installed_services_network_runs_the_lane_that_uses_it(self):
        # #1825: G-ASSIST-INSTALLED-SIGN runs in desktop-proofs; its test is
        # in crates/identityd/tests, which selects that lane too.
        self.assertEqual(pr("scripts/tuna-assist-installed-netns"), ["desktop-proofs"])

    def test_installing_tuna_assisted_runs_the_lanes_that_check_the_packages(self):
        # #1825, ADR 0023 step 3c-ii: the .deb's gate is G-ASSIST-INSTALL in
        # journey; arch-package and fedora-package run the same check.
        for path in ("crates/assisted/src/main.rs",
                     "crates/assist/src/invitation.rs",
                     "share/systemd/user/tuna-assisted.service",
                     "share/dbus-1/services/org.tunaos.Assist1.service",
                     "scripts/check-assist-install"):
            for run in range(len(m.ROTATION)):
                with self.subTest(path=path, run=run):
                    lanes = pr(path, run=run)
                    self.assertIn('journey', lanes)
                    self.assertIn('arch-package', lanes)
                    self.assertNotIn('gtk-shell', lanes)
        self.assertIn('fedora-package', pr("scripts/check-assist-install"))
        self.assertEqual(pr("scripts/lib/check-assist-install-tests.py"), ['journey'])

    def test_identityd_runs_the_lane_that_proves_its_binding(self):
        # #1547: G-IDENTITY-* run the built daemon in desktop-proofs.
        for path in ("crates/identityd/src/device.rs",
                     "crates/identityd/tests/contract.rs"):
            for run in range(len(m.ROTATION)):
                with self.subTest(path=path, run=run):
                    self.assertIn('desktop-proofs', pr(path, run=run))
                    self.assertIn('arch-package', pr(path, run=run))
                    # journey builds the .deb that ships it (G-IDENTITY-DEB).
                    self.assertIn('journey', pr(path, run=run))
                    self.assertNotIn('gtk-shell', pr(path, run=run))
        # Its run against a real Synapse (G-IDENTITY-LIVE-*).
        for path in ("scripts/tuna-identity-live-proof",
                     "scripts/lib/synapse-requirements.txt"):
            self.assertEqual(pr(path), ["desktop-proofs"])
        # Its unit and activation file: only the packages install them.
        for path in ("share/systemd/user/tuna-identityd.service",
                     "share/dbus-1/services/org.tunaos.Identity1.service"):
            for run in range(len(m.ROTATION)):
                with self.subTest(path=path, run=run):
                    self.assertEqual(pr(path, run=run), ['journey', 'arch-package'])

    def test_accounts_portal_runs_the_lane_that_activates_it(self):
        # #1548: arch-package installs the package and starts the portal
        # from its activation file.
        for path in ("crates/portal-accounts/src/service.rs",
                     "share/dbus-1/services/org.tunaos.portal.Accounts.service",
                     "share/systemd/user/tuna-portal-accounts.service"):
            for run in range(len(m.ROTATION)):
                with self.subTest(path=path, run=run):
                    self.assertIn('arch-package', pr(path, run=run))

    def test_accounts_portal_runs_its_sandboxed_app_proof(self):
        # #1548: G-ACCOUNTS-* run the built portal in desktop-proofs.
        for path in ("crates/portal-accounts/src/service.rs", "crates/portal-accounts/Cargo.toml"):
            for run in range(len(m.ROTATION)):
                with self.subTest(path=path, run=run):
                    lanes = pr(path, run=run)
                    self.assertIn('arch-package', lanes)
                    self.assertIn('desktop-proofs', lanes)
        for proof in ("scripts/tuna-accounts-portal-proof", "scripts/tuna-accounts-flatpak-proof",
                      "scripts/lib/playwright-requirements.txt"):
            self.assertEqual(pr(proof), ["desktop-proofs"])

    def test_scripts_that_hold_an_attended_help_step_run_its_lane(self):
        for name in ("control-service", "control-viewer-logic", "control-wire", "host-logic", "lan",
                     "service-session", "session", "viewer-logic"):
            with self.subTest(name=name):
                self.assertEqual(pr(f"scripts/tuna-assist-{name}-proof"), ["desktop-proofs"])

    def test_the_agent_screen_sandbox_runs_in_desktop_proofs(self):
        # ADR 0035: G-AGENT-SCREEN-* try the sandbox from inside.
        for path in ("crates/agent-screen/src/lib.rs", "crates/agent-screen/tests/isolation.rs",
                     "scripts/tuna-agent-screen-proof"):
            for run in range(len(m.ROTATION)):
                with self.subTest(path=path, run=run):
                    self.assertIn("desktop-proofs", pr(path, run=run))

    def test_cloud_drive_flatpak_proof_runs_in_desktop_proofs(self):
        # ADR 0020 3g-1: G-CLOUDDRIVE-MOUNT-FLATPAK, and its helpers.
        for path in ("scripts/tuna-clouddrive-flatpak-proof", "scripts/lib/clouddrive_flatpak.py",
                     "scripts/tuna-clouddrive-contract-proof", "scripts/tuna-clouddrive-mount-proof",
                     "scripts/tuna-scroll-settings-proof"):
            with self.subTest(path=path):
                self.assertEqual(pr(path), ["desktop-proofs"])
        # Its stand-ins are the cloud drive crate's examples.
        for path in ("crates/clouddrive/examples/flatpak-proof-app.rs",
                     "crates/clouddrive/examples/flatpak-proof-server.rs"):
            with self.subTest(path=path):
                self.assertIn("desktop-proofs", pr(path))

    def test_package_suites_the_journey_job_runs_select_journey(self):
        for path in ("scripts/lib/installed-deb-proof-tests.py",
                     "scripts/lib/deb-clean-install-tests.py",
                     "scripts/lib/release-deb-ownership-tests.py"):
            for run in (0, 4, 19):
                with self.subTest(path=path, run=run):
                    self.assertEqual(pr(path, run=run), ['journey'])

    def test_fresh_accounts_journey_runs_the_vm_lane(self):
        # tuna-vm-lane --fresh-accounts imports it; its unit suite stays a
        # check-job test.
        for run in (0, 4, 19):
            with self.subTest(run=run):
                self.assertEqual(pr("scripts/lib/fresh_accounts.py", run=run),
                                 ["arch-package", "marlin-vm"])
        self.assertEqual(pr("scripts/tests/test_fresh_accounts.py"), [])

    def test_tooling_of_other_workflows_runs_no_lane(self):
        for path in ("justfile", "scripts/tuna-corral-journey", "scripts/lib/corral_raw.py",
                     "scripts/lib/corral_qemu.py", "scripts/lib/corral_qemu_disk.go",
                     ".github/workflows/session-restore-journey.yml",
                     "scripts/tuna-variant-qualification", "scripts/lib/vm_release.py",
                     "scripts/tuna-site", "scripts/lib/tuna-site-tests.py", "site/style.css",
                     "site/site.js", ".github/workflows/pages.yml",
                     "scripts/bench-vs-gnome", "scripts/himachal-bench.sh",
                     "scripts/tuna-ci-rerun", ".github/flaky-jobs.yml",
                     "scripts/lib/bench_workload.py", "scripts/lib/bench_report.py",
                     "scripts/lib/bench_parity.py"):
            self.assertEqual(pr(path, "docs/x.md", run=3), [], path)
        # The nested session-restore proof and the installed journey share it (#1632).
        self.assertEqual(pr("scripts/lib/session_restore_evidence.py"), ["gtk-shell"])
        # Control: a script that is not listed still rotates lanes.
        self.assertIn("gtk-shell", pr("scripts/tuna-journey-helper", run=3))

    def test_edited_tests_run_the_lane_that_executes_them(self):
        # #1108: a scripts/tests/ edit used to run no lane, so a gtk-shell
        # test change first ran on main after merge.
        self.assertEqual(pr("scripts/tests/test_notify_callback_contract.py"), ["gtk-shell"])
        self.assertEqual(pr("scripts/tests/test_native_product.py"),
                         ["arch-package", "marlin-vm"])
        self.assertEqual(pr("scripts/tests/test_grid_cancel_proof.py"), ["desktop-proofs"])
        # drm-smoke's qualification closure adds the native colour consumer
        # (NEEDS: marlin-vm, which downloads arch-package).
        self.assertEqual(pr("scripts/tests/test_colord_startup.py"),
                         ["drm-smoke", "arch-package", "marlin-vm"])
        # Control: a test only the always-on check job runs adds no lane.
        self.assertEqual(pr("scripts/tests/test_disk_guard.py"), [])

    def test_remote_desktop_reference_inputs_always_run_remote_security(self):
        # #1169/#1172: the reference harness and the helpers only it runs
        # rotated remote-security in two runs out of nine, so their gates
        # (R-EIS-REVOKE, R-GRD-ENABLE) first ran after merge.
        for path in ("tests/remote-desktop-reference/run.sh",
                     "tests/remote-desktop-reference/Containerfile",
                     "scripts/tuna-remote-security",
                     "scripts/lib/tuna-portal-remote-client.py",
                     "scripts/lib/tuna-remote-ei.c",
                     "scripts/lib/tuna-remote-security-client.py"):
            for run in range(len(m.ROTATION)):
                with self.subTest(path=path, run=run):
                    self.assertEqual(pr(path, run=run), ["remote-security", "arch-package"])
        for run in range(len(m.ROTATION)):
            self.assertEqual(pr("scripts/lib/tuna-service-identity-probe.c", run=run),
                             ["gtk-shell", "remote-security", "arch-package", "marlin-vm"])
        # Control: another portal helper still rotates.
        self.assertIn("gtk-shell", pr("scripts/lib/tuna-portal-consent.py", run=0))

    def test_portal_window_proof_inputs_always_run_portal_security(self):
        for path in ("tests/portal-reference/window_frame.py",
                     "scripts/lib/tuna-portal-capture-client.py",
                     "scripts/lib/tuna-portal-consent.py"):
            for run in range(len(m.ROTATION)):
                with self.subTest(path=path, run=run):
                    self.assertIn("portal-security", pr(path, run=run))

    def test_uinput_emulators_run_drm_smoke_without_rotation(self):
        # Only tuna-drm-smoke drives them; as code paths they rotated lanes
        # and could skip drm-smoke.
        for name in ("keyboard", "touchpad"):
            for run in range(len(m.ROTATION)):
                self.assertEqual(pr(f"scripts/lib/tuna-uinput-{name}.py", run=run),
                                 ["drm-smoke", "arch-package", "marlin-vm"], name)
        # The clickpad is also V-TOUCHPAD-SWIPE's, copied into the VM image:
        # marlin-vm by its own rule, not only as drm-smoke's companion.
        lanes = next(lanes for pattern, lanes in m.OWNED if fnmatch.fnmatchcase("scripts/lib/tuna-uinput-touchpad.py", pattern))
        self.assertEqual(lanes, ["drm-smoke", "marlin-vm"])
        # The hotplug storm drives the tablet too (H-TABLET-CYCLE, #1262).
        for path in ("scripts/lib/tuna-uinput-tablet.py",
                     "tests/settings/gnome51-peripherals-tablet.gschema.xml"):
            for run in range(len(m.ROTATION)):
                self.assertEqual(pr(path, run=run),
                                 ["drm-smoke", "hotplug", "arch-package", "marlin-vm"], path)

    def test_the_cursor_plane_always_runs_drm_smoke(self):
        # #1931: D-CURSOR-PLANE is the only proof against a kernel. The
        # rest of drm/ still reaches drm-smoke by rotation alone.
        for run in range(len(m.ROTATION)):
            lanes = pr("crates/compositor/src/drm/cursor_plane.rs", run=run)
            self.assertIn("drm-smoke", lanes, run)
            self.assertIn("hotplug", lanes, run)
            self.assertEqual(pr("scripts/lib/drm_cursor_plane.py", run=run),
                             ["drm-smoke", "arch-package", "marlin-vm"], run)

    def test_direct_scanout_always_runs_drm_smoke(self):
        # #1045: D-DIRECT-SCANOUT is the only proof against a kernel.
        for run in range(len(m.ROTATION)):
            lanes = pr("crates/compositor/src/drm/direct_scanout.rs", run=run)
            self.assertIn("drm-smoke", lanes, run)
            self.assertIn("hotplug", lanes, run)
            for path in ("scripts/lib/drm_primary_plane.py",
                         "crates/compositor/examples/tuna-scanout-client.rs"):
                self.assertIn("drm-smoke", pr(path, run=run), (path, run))
            # The cost sampler, tuna-drm-cost and their unit tests run nowhere else.
            for path in ("scripts/lib/drm_frame_cost.py", "scripts/tests/test_drm_frame_cost.py",
                         "scripts/tuna-drm-cost"):
                self.assertEqual(pr(path, run=run), ["drm-smoke", "arch-package", "marlin-vm"], (path, run))

    def test_small_damage_gate_inputs_run_drm_smoke(self):
        # D-SMALL-DAMAGE's client, judge and unit tests run nowhere else.
        for run in range(len(m.ROTATION)):
            for path in ("crates/compositor/examples/tuna-small-damage-client.rs",
                         "scripts/lib/drm_small_damage.py",
                         "scripts/tests/test_drm_small_damage.py"):
                self.assertIn("drm-smoke", pr(path, run=run), (path, run))

    def test_vrr_always_runs_drm_smoke(self):
        # #2659: D-VRR is the only session with it.
        for run in range(len(m.ROTATION)):
            lanes = pr("crates/compositor/src/drm/vrr.rs", run=run)
            self.assertIn("drm-smoke", lanes, run)
            self.assertIn("hotplug", lanes, run)

    def test_tearing_control_always_runs_drm_smoke(self):
        # #2660: D-TEARING-CONTROL is the only proof against a kernel.
        for run in range(len(m.ROTATION)):
            for path in ("crates/compositor/src/drm/async_flip.rs",
                         "crates/compositor/src/tearing_control.rs",
                         "scripts/lib/drm_async_flip.py"):
                self.assertIn("drm-smoke", pr(path, run=run), (path, run))

    def test_the_input_thread_always_runs_drm_smoke(self):
        # #1931: D-INPUT-THREAD is its only proof on real libinput.
        for run in range(len(m.ROTATION)):
            lanes = pr("crates/compositor/src/drm/input_thread.rs", run=run)
            self.assertIn("drm-smoke", lanes, run)
            self.assertIn("hotplug", lanes, run)

    def test_the_cursor_thread_always_runs_drm_smoke(self):
        # #1931: D-CURSOR-STALL is its only proof against a kernel.
        for run in range(len(m.ROTATION)):
            lanes = pr("crates/compositor/src/drm/cursor_thread.rs", run=run)
            self.assertIn("drm-smoke", lanes, run)
            self.assertIn("hotplug", lanes, run)

    def test_the_main_loop_stall_always_runs_drm_smoke(self):
        # #1931: only D-CURSOR-STALL and D-CURSOR-CONSTRAINED stall the
        # main loop.
        for run in range(len(m.ROTATION)):
            lanes = pr("crates/compositor/src/drm/main_loop_stall.rs", run=run)
            self.assertIn("drm-smoke", lanes, run)
            self.assertIn("hotplug", lanes, run)
            self.assertIn("drm-smoke", pr("scripts/lib/drm_main_loop_stall.sh", run=run), run)

    def test_the_pointer_lock_client_always_runs_drm_smoke(self):
        # #1931: only D-CURSOR-CONSTRAINED runs it.
        for run in range(len(m.ROTATION)):
            lanes = pr("crates/compositor/examples/tuna-pointer-lock-client.rs", run=run)
            self.assertIn("drm-smoke", lanes, run)

    def test_the_libinput_boundary_always_runs_drm_smoke(self):
        # #1931: only drm-smoke's uinput devices reach the DRM backend's
        # event conversion, device table and commands (D-POINTER-SETTINGS,
        # D-KEYBOARD-LEDS), touch mapping and tablets (D-TABLET); drm/*
        # alone gives hotplug.
        for name in ("input_event", "input_drain", "devices", "libinput", "touch", "tablet"):
            for run in range(len(m.ROTATION)):
                lanes = pr(f"crates/compositor/src/drm/{name}.rs", run=run)
                self.assertIn("drm-smoke", lanes, (name, run))
                self.assertIn("hotplug", lanes, (name, run))

    def test_touchscreen_gestures_always_run_drm_smoke(self):
        # P-DS-04, #2013: only drm-smoke's uinput touchscreen drives the
        # stage gestures (D-TOUCH-CANCEL, D-TOUCH-STRIP).
        for path in ("touch_gesture.rs", "runtime/touch.rs"):
            for run in range(len(m.ROTATION)):
                lanes = pr(f"crates/compositor/src/{path}", run=run)
                self.assertIn("drm-smoke", lanes, (path, run))
                self.assertTrue(set(m.CORE) <= set(lanes), (path, run))

    def test_touchpad_gestures_always_run_drm_smoke(self):
        # P-IN-02: D-TOUCHPAD-SWIPE is the only real-libinput proof of the
        # touchpad gestures. Its GTK client runs that lane alone; the
        # gesture tracker is code, so CORE and the rotation run beside it.
        for run in range(len(m.ROTATION)):
            self.assertEqual(pr("scripts/lib/tuna-touchpad-client.py", run=run),
                             ["drm-smoke", "arch-package", "marlin-vm"], run)
            for tracker in ("touchpad_swipe", "workspace_slide"):
                lanes = pr(f"crates/compositor/src/{tracker}.rs", run=run)
                self.assertIn("drm-smoke", lanes, (tracker, run))
                self.assertTrue(set(m.CORE) <= set(lanes), (tracker, run))

    def test_gpu_reset_detection_always_runs_drm_smoke(self):
        for run in range(len(m.ROTATION)):
            for source in ("gpu_reset.rs", "buffer_upload.rs"):
                self.assertIn("drm-smoke", pr(f"crates/compositor/src/{source}", run=run), source)

    def test_native_desktop_driver_runs_the_vm_lane_that_drives_it(self):
        # #1013: a shared-driver change runs the VM lane whose autotz profile
        # drives it, not whatever slice the rotation picks.
        for run in range(len(m.ROTATION)):
            with self.subTest(run=run):
                self.assertEqual(pr("scripts/lib/vm_native_desktop.py", run=run),
                                 ["arch-package", "marlin-vm"])

    def test_proof_example_clients_run_the_lane_that_runs_them(self):
        # G-SUBSURFACE-STACKING's client runs only in the gtk-shell job's
        # --subsurface-only slice; the check job compiles it.
        for run in (0, 4, 19):
            with self.subTest(run=run):
                self.assertEqual(pr("crates/compositor/examples/tuna-subsurface-client.rs", run=run),
                                 ["gtk-shell"])
        # Control: the compositor code it proves still rotates lanes.
        lanes = pr("crates/compositor/src/runtime_surface_order_tests.rs", run=3)
        self.assertIn("gtk-shell", lanes)
        self.assertGreater(len(lanes), 1)

    def test_screenshot_screen_selectors_run_the_two_output_leg(self):
        # D-SCREENSHOT-KEYS-MULTI (scripts/tuna-drm-dual, drm-smoke) proves
        # the per-monitor screen selectors; the GTK shell proof their keys.
        # drm-smoke's qualification closure adds the native colour consumer
        # (NEEDS: marlin-vm, which needs arch-package).
        # The UI an app's portal request opens also runs V-PORTAL-INTERACTIVE.
        for path, portal in (("crates/shell-gtk/src/screenshot_ui.rs", ["portal-security"]),
                             ("crates/shell-common/src/screenshot_rules.rs", ["portal-security"]),
                             ("crates/shell-common/src/screenshot_screens.rs", [])):
            for run in range(len(m.ROTATION)):
                with self.subTest(path=path, run=run):
                    self.assertEqual(pr(path, run=run),
                                     ["drm-smoke", "desktop-proofs", "gtk-shell", *portal,
                                      "arch-package", "marlin-vm"])
        # Control: the area selection's keys still rotate lanes.
        lanes = pr("crates/shell-common/src/screenshot_selection.rs", run=3)
        self.assertIn("gtk-shell", lanes)
        self.assertEqual(set(m.rotation(3, 2)) - set(lanes), set())

    def test_interactive_portal_screenshots_run_portal_security(self):
        # V-PORTAL-INTERACTIVE and V-PORTAL-PICK-COLOR (#590) run only in
        # portal-security.
        for path in ("crates/shell-common/src/screenshot_request.rs",
                     "crates/shell-gtk/src/color_picker.rs",
                     "crates/compositor/src/screenshot.rs",
                     "scripts/lib/tuna-portal-interactive-ui.py",
                     "scripts/lib/tuna-portal-pick-color.py",
                     "scripts/lib/tuna_portal_area.py"):
            for run in range(len(m.ROTATION)):
                with self.subTest(path=path, run=run):
                    self.assertIn("portal-security", pr(path, run=run))
        # V-CAPTURE-PICK-COLOR (#590) picks on the booted image.
        for run in range(len(m.ROTATION)):
            with self.subTest(run=run):
                self.assertIn("marlin-vm", pr("crates/shell-gtk/src/color_picker.rs", run=run))
        # V-CAPTURE-SCREENSHOT compares its area picture with the same check.
        for run in range(len(m.ROTATION)):
            with self.subTest(run=run):
                self.assertIn("marlin-vm", pr("scripts/lib/tuna_portal_area.py", run=run))

    def test_pointer_aids_run_the_two_output_leg(self):
        # D-A11Y-DWELL-OUTPUT (scripts/tuna-drm-dual, drm-smoke) proves the
        # pie timer and crosshair on a second output; gtk-shell the clicks.
        for path in ("crates/compositor/src/pointer_aids.rs",
                     "crates/compositor/src/runtime/aids.rs",
                     "crates/shell-gtk/src/pointer_a11y.rs"):
            for run in range(len(m.ROTATION)):
                with self.subTest(path=path, run=run):
                    lanes = pr(path, run=run)
                    self.assertIn("drm-smoke", lanes)
                    self.assertIn("gtk-shell", lanes)

    def test_magnifier_runs_the_two_output_leg(self):
        # D-MAGNIFIER-MULTI (scripts/tuna-drm-dual, drm-smoke) proves each
        # output's own zoom region; gtk-shell runs the nested M-* gates.
        for run in range(len(m.ROTATION)):
            with self.subTest(run=run):
                lanes = pr("crates/compositor/src/magnifier.rs", run=run)
                for lane in ("drm-smoke", "desktop-proofs", "gtk-shell"):
                    self.assertIn(lane, lanes)

    def test_pull_requests_never_rotate_the_push_only_image_lane(self):
        self.assertNotIn("marlin-image", m.ROTATION)
        for run in range(len(m.ROTATION)):
            self.assertNotIn("marlin-image", pr("crates/compositor/src/lib.rs", run=run))


class CoreApps(unittest.TestCase):
    """The native Core consumer (image, every leg, join) is selected as one."""

    # The pull-request rule the select-lanes shell applied to the single
    # core-apps matrix leg before it became parallel legs.
    BEFORE = re.compile(r'^(scripts/lib/(core_apps|vm_native_desktop|vm_guest_agent|vm_strip_)'
                        r'|scripts/tuna-vm-strip-image'
                        r'|packaging/marlin/vm-lane/(core-apps|tuna-core-apps-install|tuna-native-session|Containerfile))')
    # The consumer's own code, which alone selects it on a pull request
    # until its legs pass (tuna-desktop#1881).
    OWN = re.compile(r'^(scripts/lib/core_apps|packaging/marlin/vm-lane/(core-apps|tuna-core-apps-install))')
    SOURCES = ('scripts/lib/core_apps.py', 'scripts/lib/core_apps_legs.py', 'scripts/lib/core_apps_system.py',
               'scripts/lib/vm_native_desktop.py', 'scripts/lib/vm_guest_agent.py',
               'scripts/lib/vm_strip_image.py', 'scripts/lib/vm_strip_acceptance.py', 'scripts/tuna-vm-strip-image',
               'packaging/marlin/vm-lane/core-apps/web.py', 'packaging/marlin/vm-lane/tuna-core-apps-install',
               'packaging/marlin/vm-lane/tuna-native-session/native_session.py',
               'packaging/marlin/vm-lane/Containerfile', 'packaging/marlin/vm-lane/Containerfile.core-apps')
    OTHERS = ('scripts/tuna-vm-lane', 'scripts/lib/vm_gnome_reference.py', 'packaging/marlin/Containerfile',
              'packaging/marlin/vm-lane/tuna-vm-lifecycle', 'packaging/marlin/vm-lane/gdm51/Containerfile',
              'packaging/arch/PKGBUILD', 'share/pam.d/tuna-lock', 'crates/compositor/src/lib.rs',
              'scripts/lib/core-apps.py', 'docs/vm-lifecycle.md', '.github/workflows/ci.yml',
              'scripts/tests/test_core_apps_legs.py', 'xscripts/lib/core_apps.py')

    def selected(self, event, *changed, run=0):
        lanes = m.select(event, run, 2, list(changed))[0]
        return m.core_apps(event, lanes, list(changed))

    def test_schedule_and_dispatch_select_it_with_marlin_vm(self):
        for event in ('schedule', 'workflow_dispatch'):
            self.assertTrue(self.selected(event))
            self.assertFalse(m.core_apps(event, ['journey'], []))

    def test_push_does_not_select_it_until_its_legs_pass(self):
        # tuna-desktop#1881: drop this test and the push guard once they do.
        self.assertIn('marlin-vm', m.select('push', 0, 2, [])[0])
        self.assertFalse(self.selected('push'))

    def test_pull_request_selects_it_only_for_its_own_code_until_its_legs_pass(self):
        for path in self.SOURCES + self.OTHERS:
            for run in range(len(m.ROTATION)):
                lanes = pr(path, run=run)
                before = 'marlin-vm' in lanes and self.OWN.search(path) is not None
                with self.subTest(path=path, run=run):
                    self.assertEqual(m.core_apps('pull_request', lanes, [path]), before)
        for path in self.SOURCES:
            own = self.OWN.search(path) is not None
            self.assertEqual(self.selected('pull_request', path), own, path)
            self.assertEqual(self.selected('pull_request', 'docs/x.md', path, 'crates/shell/src/lib.rs'), own, path)
        # tuna-desktop#1881: until the legs pass, what they boot alone does
        # not run them; drop this with the guard.
        self.assertIn('marlin-vm', pr('scripts/lib/vm_strip_acceptance.py'))
        self.assertFalse(self.selected('pull_request', 'scripts/lib/vm_strip_acceptance.py'))
        # marlin-vm alone (rotated or owned) never selects the Core consumer.
        rotated = next(run for run in range(len(m.ROTATION)) if 'marlin-vm' in m.rotation(run, 2))
        self.assertIn('marlin-vm', pr('crates/compositor/src/lib.rs', run=rotated))
        self.assertFalse(self.selected('pull_request', 'crates/compositor/src/lib.rs', run=rotated))
        self.assertIn('marlin-vm', pr('scripts/tuna-vm-lane'))
        self.assertFalse(self.selected('pull_request', 'scripts/tuna-vm-lane'))
        self.assertEqual(pr('.github/workflows/ci.yml'), m.LANES)
        self.assertFalse(self.selected('pull_request', '.github/workflows/ci.yml'))

    def test_no_marlin_vm_lane_means_no_core_consumer(self):
        self.assertFalse(self.selected('pull_request', 'docs/vm-lifecycle.md'))
        self.assertFalse(m.core_apps('pull_request', [], ['scripts/lib/core_apps.py']))
        self.assertFalse(m.core_apps('push', [], []))

    def test_command_emits_both_outputs(self):
        def outputs(*argv, changed=''):
            result = subprocess.run([str(ROOT / 'scripts/ci-select-lanes'), *argv], input=changed, text=True,
                                    capture_output=True, check=True, cwd=ROOT,
                                    env={'PATH': '/usr/bin:/bin'})
            return dict(line.split('=', 1) for line in result.stdout.splitlines())
        primary = json.dumps(m.vm_matrix('pull_request'), separators=(',', ':'))
        selected = outputs('--event', 'pull_request', '--changed', '-', changed='scripts/lib/core_apps_legs.py\n')
        self.assertEqual(selected, {'lanes': '["arch-package","marlin-vm"]', 'vm_matrix': primary,
                                    'core_apps': 'true'})
        self.assertEqual(outputs('--event', 'pull_request', '--changed', '-', changed='scripts/tuna-vm-lane\n'),
                         {'lanes': '["arch-package","marlin-vm"]', 'vm_matrix': primary, 'core_apps': 'false'})
        self.assertEqual(outputs('--event', 'pull_request', '--changed', '-', changed='README.md\n'),
                         {'lanes': '[]', 'vm_matrix': primary, 'core_apps': 'false'})
        every = outputs('--event', 'schedule')
        battery = [lane for lane in m.LANES if lane not in m.MERGE_QUEUE]
        self.assertEqual((json.loads(every['lanes']), every['core_apps']), (battery, 'true'))
        pushed = outputs('--event', 'push')
        self.assertEqual((json.loads(pushed['lanes']), pushed['core_apps']), (battery, 'false'))


# The lanes ci.yml's package-proofs job runs, in order.
PACKAGE_LANES = ["portal-security", "remote-security", "niri-parity", "blur-parity", "session-restore-gtk"]


class WorkflowEdits(unittest.TestCase):
    """An edit to ci.yml selects the lanes whose job changed, not every lane."""

    BASE = """
on: {pull_request: {}}
x-runner: &runner ubuntu-latest
jobs:
  select-lanes: {runs-on: *runner, steps: [{run: a}]}
  check: {runs-on: *runner, steps: [{run: a}]}
  journey: {runs-on: *runner, steps: [{run: a}]}
  drm-smoke: {runs-on: *runner, steps: [{run: a}]}
  gdm51-native-package: {runs-on: *runner, steps: [{run: a}]}
  ci-gate: {runs-on: *runner, steps: [{run: a}]}
"""

    def lanes(self, old, new):
        return m.workflow_lanes(self.BASE, self.BASE.replace(old, new))

    def test_lane_job_edit_selects_only_that_lane(self):
        text = self.BASE.replace("  drm-smoke: {runs-on: *runner, steps: [{run: a}]}",
                                 "  drm-smoke: {runs-on: *runner, steps: [{run: b}]}")
        self.assertEqual(m.workflow_lanes(self.BASE, text), {"drm-smoke"})
        # Only drm-smoke's job changed; its closure still adds the native
        # colour consumer (NEEDS).
        self.assertEqual(m.select("pull_request", 0, 2, [m.WORKFLOW], {"drm-smoke"})[0],
                         ["drm-smoke", "arch-package", "marlin-vm"])

    def test_factory_job_belongs_to_the_marlin_vm_lane(self):
        text = self.BASE.replace("  gdm51-native-package: {runs-on: *runner, steps: [{run: a}]}",
                                 "  gdm51-native-package: {runs-on: *runner, steps: [{run: b}]}")
        self.assertEqual(m.workflow_lanes(self.BASE, text), {"marlin-vm"})

    def test_check_and_gate_edits_select_no_lane(self):
        text = self.BASE.replace("  check: {runs-on: *runner, steps: [{run: a}]}",
                                 "  check: {runs-on: *runner, steps: [{run: b}]}")
        self.assertEqual(m.workflow_lanes(self.BASE, text), set())

    def test_shared_edits_fall_back_to_every_lane(self):
        # A changed anchor edits every aliasing job; triggers, select-lanes
        # and unknown jobs are shared; so is anything unparseable.
        self.assertIsNone(self.lanes("ubuntu-latest", "ubuntu-26.04"))
        self.assertIsNone(self.lanes("on: {pull_request: {}}", "on: {push: {}}"))
        self.assertIsNone(m.workflow_lanes(self.BASE, self.BASE.replace(
            "  select-lanes: {runs-on: *runner, steps: [{run: a}]}",
            "  select-lanes: {runs-on: *runner, steps: [{run: b}]}")))
        self.assertIsNone(m.workflow_lanes(self.BASE, self.BASE + "  mystery: {runs-on: *runner}\n"))
        self.assertIsNone(m.workflow_lanes("", self.BASE))
        self.assertEqual(m.select("pull_request", 0, 2, [m.WORKFLOW], None)[0], m.LANES)

    ARTIFACTS = """
jobs:
  select-lanes: {runs-on: x, steps: [{run: a}]}
  check:
    runs-on: x
    steps: [{run: a}, {uses: actions/upload-artifact@v1, with: {name: test-list}}]
  arch-package:
    runs-on: x
    needs: [select-lanes, check]
    steps: [{run: a}, {uses: actions/upload-artifact@v1, with: {name: tuna-arch}}]
  marlin-image:
    runs-on: x
    needs: [select-lanes, arch-package]
    steps: [{uses: actions/download-artifact@v1, with: {name: tuna-arch}}]
  marlin-vm:
    runs-on: x
    needs: [select-lanes, arch-package]
    steps:
      - uses: actions/download-artifact@v1
        with: {name: tuna-arch}
      - uses: actions/upload-artifact@v1
        with: {name: "${{ matrix.artifact }}"}
  gtk-shell:
    runs-on: x
    needs: [select-lanes]
    outputs: {proof_artifact_id: "${{ steps.up.outputs.artifact-id }}"}
    steps: [{run: a}]
  parity-ledger:
    runs-on: x
    needs: [select-lanes, check, gtk-shell, marlin-vm]
    steps:
      - uses: actions/download-artifact@v1
        with: {name: test-list}
      - uses: actions/download-artifact@v1
        with: {artifact-ids: "${{ needs.gtk-shell.outputs.proof_artifact_id }}"}
      - uses: actions/download-artifact@v1
        with: {name: marlin-vm}
  journey:
    runs-on: x
    needs: [select-lanes]
    steps: [{run: a}]
"""

    def artifact_lanes(self, job):
        text = self.ARTIFACTS.replace(f"  {job}:", f"  {job}:\n    env: {{X: '1'}}", 1)
        return m.workflow_lanes(self.ARTIFACTS, text)

    def test_producer_edit_selects_the_jobs_that_download_its_artifacts(self):
        self.assertEqual(m.artifact_consumers(yaml.safe_load(self.ARTIFACTS)["jobs"])["arch-package"],
                         {"marlin-image", "marlin-vm"})
        # arch-package -> marlin-image and marlin-vm -> (matrix upload) parity-ledger.
        self.assertEqual(self.artifact_lanes("arch-package"),
                         {"arch-package", "marlin-image", "marlin-vm", "parity-ledger"})
        self.assertEqual(self.artifact_lanes("marlin-image"), {"marlin-image"})

    def test_check_edit_selects_the_consumer_of_its_test_list(self):
        self.assertEqual(self.artifact_lanes("check"), {"parity-ledger"})

    def test_a_job_that_selects_an_artifact_by_output_id_is_a_consumer(self):
        self.assertEqual(self.artifact_lanes("gtk-shell"), {"gtk-shell", "parity-ledger"})

    def test_a_pattern_download_of_a_matrix_upload_is_a_consumer(self):
        # The gtk-shell job merges its shards' gtk-shell-shard-N artifacts.
        jobs = yaml.safe_load("""
jobs:
  gtk-shell-shard:
    strategy: {matrix: {shard: [1, 2]}}
    steps:
      - uses: actions/upload-artifact@v1
        with: {name: "gtk-shell-shard-${{ matrix.shard }}"}
  gtk-shell:
    needs: [gtk-shell-shard]
    steps:
      - uses: actions/download-artifact@v1
        with: {pattern: gtk-shell-shard-*}
  journey:
    needs: [gtk-shell-shard]
    steps:
      - uses: actions/download-artifact@v1
        with: {pattern: journey-shard-*}
""")["jobs"]
        self.assertEqual(m.artifact_consumers(jobs)["gtk-shell-shard"], {"gtk-shell"})

    def test_a_job_not_needing_the_producer_is_not_a_consumer(self):
        # journey downloads nothing and needs nothing from the others.
        self.assertEqual(self.artifact_lanes("journey"), {"journey"})
        text = self.ARTIFACTS.replace("needs: [select-lanes, arch-package]\n    steps:\n      - uses",
                                      "needs: [select-lanes]\n    steps:\n      - uses", 1)
        self.assertEqual(m.artifact_consumers(yaml.safe_load(text)["jobs"])["arch-package"], {"marlin-image"})

    def test_real_workflow_boundaries(self):
        base = (ROOT / ".github/workflows/ci.yml").read_text()

        def lanes(job):
            marker = base.index(f"\n  {job}:")
            steps = base.index("\n    steps:", marker)
            return m.workflow_lanes(base, base[:steps] + "\n    env:\n      X: '1'" + base[steps:])
        self.assertEqual(lanes("arch-package"),
                         {"arch-package", "portal-security", "remote-security", "niri-parity",
                          "blur-parity", "session-restore-gtk", "marlin-image", "marlin-vm",
                          "parity-ledger"})
        # One job runs five lanes: its edit selects them all and their ledger.
        self.assertEqual(lanes("package-proofs"), {*PACKAGE_LANES, "parity-ledger"})
        self.assertEqual(lanes("check"), {"parity-ledger"})
        self.assertEqual(lanes("ci-gate"), set())
        # The journey no longer waits for check, yet its shots still feed the ledger and docs.
        self.assertEqual(lanes("journey"), {"journey", "parity-ledger", "docs-shots"})
        # The consolidated proofs' shots feed docs-shots; the smoke feeds nothing.
        self.assertEqual(lanes("desktop-proofs"), {"desktop-proofs", "parity-ledger", "docs-shots"})
        # The comparison is that lane's second job; nothing downloads its artifact.
        self.assertEqual(lanes("grid-cancel-comparison"), {"desktop-proofs"})
        self.assertEqual(lanes("gtk-shell-smoke"), {"gtk-shell-smoke"})
        # The shard jobs belong to their lanes and feed their aggregators'
        # consumers.
        self.assertEqual(lanes("gtk-shell-shard"), {"gtk-shell", "parity-ledger"})
        self.assertEqual(lanes("journey-shard"), {"journey", "parity-ledger", "docs-shots"})
        self.assertEqual(lanes("journey-package"), {"journey", "parity-ledger", "docs-shots"})
        # The smoke and nix-package alias gtk-shell's apt step: editing it
        # reruns all three.
        anchor = base.index("&gtk-shell-apt")
        end = base.index("\n", base.index("run:", anchor))
        self.assertEqual(m.workflow_lanes(base, base[:end] + " xterm" + base[end:]),
                         {"gtk-shell", "gtk-shell-smoke", "nix-package", "parity-ledger"})


class WorkflowSync(unittest.TestCase):
    def setUp(self):
        self.jobs = yaml.safe_load((ROOT / ".github/workflows/ci.yml").read_text())["jobs"]

    @staticmethod
    def needs(job):
        value = job.get("needs", [])
        return [value] if isinstance(value, str) else value


    def test_journey_invokes_real_transition_package_suite(self):
        commands = [step.get('run', '') for step in self.jobs['journey-package']['steps']]
        self.assertIn('python3 scripts/lib/transition-package-policy-tests.py', commands)
        installs = [command for command in commands if 'apt-get install' in command]
        self.assertTrue(any('build-essential' in command and 'desktop-file-utils' in command for command in installs))

    def test_journey_run_lib_suites_select_journey(self):
        # A scripts/lib/*-tests.py suite the journey job runs must select
        # journey when edited, or it first runs after merge.
        tracked = subprocess.run(["git", "ls-files", "scripts/lib/*-tests.py"], cwd=ROOT, check=True,
                                 capture_output=True, text=True).stdout.split()
        commands = [step.get('run', '') for step in self.jobs['journey-package']['steps']]
        run = [path for path in tracked if f'python3 {path}' in commands]
        self.assertIn('scripts/lib/deb-clean-install-tests.py', run)
        for path in run:
            with self.subTest(test=path):
                self.assertEqual(pr(path, size=0), ['journey'])

    def test_the_packaged_identity_service_reaches_the_ledger(self):
        # #1547: G-IDENTITY-DEB is written only after the clean install
        # passed and printed the line check-deb-clean-install ends its
        # activation probe with.
        steps = self.jobs['journey-package']['steps']
        clean = next(i for i, step in enumerate(steps)
                     if 'scripts/check-deb-clean-install package-artifacts' in step.get('run', ''))
        script = steps[clean]['run']
        line = 'identity service: packaged D-Bus activation OK (WhoAmI answers NoAccount)'
        self.assertIn(f'echo "{line}"', (ROOT / 'scripts/check-deb-clean-install').read_text())
        drive = 'cloud drive service: installed, not enabled'
        self.assertIn(f'echo "{drive}"', (ROOT / 'scripts/check-deb-clean-install').read_text())
        opener = 'cloud drive opener: installed'
        self.assertIn(f'echo "{opener}"', (ROOT / 'scripts/check-deb-clean-install').read_text())
        both = f'{drive}\n{opener}\n{line}'
        # #1825: G-ASSIST-INSTALL needs both lines of check-assist-install.
        check = (ROOT / 'scripts/check-assist-install').read_text()
        installed = 'attended-help service: installed, not enabled'
        activated = 'attended-help service: D-Bus activation OK (org.tunaos.Assist1 owned, no UDP socket)'
        self.assertIn(f"INSTALLED = '{installed}'", check)
        self.assertIn('D-Bus activation OK ({BUS_NAME} owned, no UDP socket)', check)
        every = f'{both}\n{installed}\n{activated}'
        for output, status, passes, gates in (
                (every, 0, True, ['G-IDENTITY-DEB', 'G-CLOUDDRIVE-DEB', 'G-ASSIST-INSTALL']),
                (both, 0, False, ['G-IDENTITY-DEB', 'G-CLOUDDRIVE-DEB']),
                (f'{both}\n{installed}', 0, False, ['G-IDENTITY-DEB', 'G-CLOUDDRIVE-DEB']),
                (both, 1, False, []),
                ('no such line', 0, False, []),
                # #1977: without its own line there is no cloud drive gate.
                (line, 0, False, ['G-IDENTITY-DEB']),
                # #1979: the same gate needs the opener's files.
                (f'{drive}\n{line}', 0, False, ['G-IDENTITY-DEB'])):
            with self.subTest(output=output, status=status), tempfile.TemporaryDirectory() as temp:
                checker = Path(temp) / 'scripts/check-deb-clean-install'
                checker.parent.mkdir()
                checker.write_text(f'#!/bin/sh\necho "{output}"\nexit {status}\n')
                checker.chmod(0o755)
                # GitHub's default shell for a run step.
                result = subprocess.run(['bash', '-e', '-c', script], cwd=temp, capture_output=True,
                                        env=dict(os.environ, RUNNER_TEMP=temp), timeout=30)
                self.assertEqual(result.returncode == 0, passes)
                assertions = Path(temp) / 'identity-deb/assertions.txt'
                written = assertions.read_text().splitlines() if assertions.exists() else []
                self.assertEqual([row.split(' pass ')[0] for row in written], gates)
        uploads = [step['with'] for step in steps[clean + 1:]
                   if step.get('uses', '').startswith('actions/upload-artifact@')]
        self.assertIn(('identity-deb', '${{ runner.temp }}/identity-deb/'),
                      [(upload['name'], upload['path']) for upload in uploads])
        ledger = self.jobs['parity-ledger']['steps']
        self.assertIn({'name': 'identity-deb', 'path': 'ledger-in/identity-deb'},
                      [step.get('with', {}) for step in ledger])
        self.assertIn('--assertions ledger-in/identity-deb/assertions.txt',
                      ' '.join(step.get('run', '') for step in ledger))
        self.assertIn('proof:G-IDENTITY-DEB', (ROOT / 'docs/parity/P-EX-IDENTITY.md').read_text())
        self.assertIn('proof:G-CLOUDDRIVE-DEB', (ROOT / 'docs/parity/P-EX-CLOUDDRIVE.md').read_text())
        self.assertIn('proof:G-ASSIST-INSTALL', (ROOT / 'docs/parity/P-EX-ASSIST.md').read_text())

    def test_the_packaged_cloud_drive_files_plugin_reaches_the_ledger(self):
        # #1979: G-CLOUDDRIVE-FILES-DEB is written only after the plugin's
        # suite passed on the copy extracted from the built .deb.
        steps = self.jobs['journey-package']['steps']
        clean = next(i for i, step in enumerate(steps)
                     if 'scripts/check-deb-clean-install package-artifacts' in step.get('run', ''))
        index = next(i for i, step in enumerate(steps)
                     if 'TUNA_NAUTILUS_CLOUDDRIVE_PLUGIN=' in step.get('run', ''))
        # After the step that starts the assertions file, before its upload.
        self.assertEqual(index, clean + 1)
        self.assertNotIn('if', steps[index])
        script = steps[index]['run'].replace('/usr/bin/python3', 'fake-python3')
        for status in (0, 1):
            with self.subTest(status=status), tempfile.TemporaryDirectory() as temp:
                for name, body in (
                        ('dpkg-deb', 'exit 0'),
                        ('fake-python3', 'printf "%s" "$TUNA_NAUTILUS_CLOUDDRIVE_PLUGIN" '
                                         f'>"$RUNNER_TEMP/tested"; exit {status}')):
                    tool = Path(temp) / name
                    tool.write_text(f'#!/bin/sh\n{body}\n')
                    tool.chmod(0o755)
                assertions = Path(temp) / 'identity-deb/assertions.txt'
                assertions.parent.mkdir()
                assertions.write_text('earlier\n')
                result = subprocess.run(
                    ['bash', '-e', '-c', script], cwd=temp, capture_output=True, timeout=30,
                    env=dict(os.environ, RUNNER_TEMP=temp, PATH=temp + os.pathsep + os.environ['PATH']))
                self.assertEqual(result.returncode, status)
                self.assertTrue((Path(temp) / 'tested').read_text().endswith(
                    '/usr/share/nautilus-python/extensions/tuna-clouddrive.py'))
                self.assertEqual([row.split(' pass ')[0] for row in assertions.read_text().splitlines()],
                                 ['earlier'] + (['G-CLOUDDRIVE-FILES-DEB'] if status == 0 else []))
        self.assertIn('proof:G-CLOUDDRIVE-FILES-DEB',
                      (ROOT / 'docs/parity/P-EX-CLOUDDRIVE.md').read_text())

    def test_journey_proves_the_installed_greeter(self):
        # The login screen from the installed .deb's own binaries, after
        # the install step, gating even when an earlier proof failed: in
        # journey-shard 5, which runs no part of the installed GTK proof.
        steps = self.jobs['journey-shard']['steps']
        names = [step.get('name', '') for step in steps]
        install = names.index('Install exact Debian-format candidate and isolated companion fixtures')
        greeter = next(i for i, step in enumerate(steps)
                       if 'scripts/tuna-greeter-proof' in step.get('run', ''))
        self.assertGreater(greeter, install)
        step = steps[greeter]
        self.assertEqual(step['env']['TUNA_PROOF_BIN_DIR'], '/usr/bin')
        self.assertEqual(step['if'], '${{ matrix.shard == 5 && !cancelled() }}')
        self.assertEqual(step['timeout-minutes'], 10)
        self.assertIn('scripts/tuna-greeter-proof --artifacts journey-artifacts/greeter', step['run'])
        self.assertIn('dpkg-query -S /usr/bin/tuna-compositor /usr/bin/tuna-greeter', step['run'])
        ledger = ' '.join(step.get('run', '') for step in self.jobs['parity-ledger']['steps'])
        self.assertIn('--assertions ledger-in/journey/greeter/assertions.txt', ledger)
        downloads = [step.get('with', {}) for step in self.jobs['parity-ledger']['steps']]
        self.assertIn({'name': 'journey-shots', 'path': 'ledger-in/journey'}, downloads)

    def test_arch_package_smoke_runs_the_installed_greeter(self):
        smoke = next(step['run'] for step in self.jobs['arch-package']['steps']
                     if 'pacman -U' in step.get('run', ''))
        self.assertIn('tuna-greeter; do "$bin" --version; done', smoke)
        self.assertIn('test -f /usr/lib/systemd/user/tuna-greeter.service', smoke)
        self.assertIn('test -f /usr/share/tuna-desktop/greeter/gnome-login.session.conf', smoke)
        self.assertIn('test ! -e /etc/systemd/user/gnome-session@gnome-login.target.d', smoke)

    def arch_portal_check(self):
        """The arch-package install step and its Accounts portal fragment."""
        step = next(step for step in self.jobs['arch-package']['steps']
                    if 'pacman -U' in step.get('run', ''))
        run = step['run']
        return step, run[run.index('# The first call starts the Accounts portal'):
                         run.index('# The login screen ships inactive')]

    def test_arch_package_portal_introspection_is_bounded(self):
        # #2140: the activated portal outlived its private bus, and a command
        # substitution waiting on its stdout would hang the job.
        step, fragment = self.arch_portal_check()
        self.assertLessEqual(step.get('timeout-minutes', 360), 10)
        code = re.sub(r'^\s*#.*\n', '', fragment, flags=re.MULTILINE).replace('\\\n', ' ')
        calls = [line.strip() for line in code.splitlines() if 'gdbus introspect' in line]
        self.assertEqual(len(calls), 1)
        # `\s`, not a space: test_proof_session.py refuses the literal command
        # in scripts/lib, where proofs must use tuna-proof-session.
        self.assertRegex(calls[0], r'^timeout --kill-after=5 60 dbus-run-session\s-- gdbus introspect ')
        self.assertNotRegex(code, r'(\$\(|`)[^)`]*gdbus introspect')
        self.assertRegex(calls[0], r' </dev/null >"\$portal_logs/stdout" 2>"\$portal_logs/stderr" ')
        self.assertIn('for method in GetIdentity ResolveCollaborators SignIn; do', code)

    def run_arch_portal_check(self, session):
        """Run the fragment as the container does, with `session` as the body
        of dbus-run-session. pkill is a stub too: the real one would stop the
        portal of the desktop running this test."""
        _, fragment = self.arch_portal_check()
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            stubs = tmp / 'bin'
            stubs.mkdir()
            for name, body in (('dbus-run-session', session),
                               ('pkill', 'echo "$*" >>"$STUB_DIR/pkill"; exit 1')):
                (stubs / name).write_text(f'#!/bin/sh\n{body}\n')
                (stubs / name).chmod(0o755)
            env = {**os.environ, 'PATH': f"{stubs}:{os.environ['PATH']}",
                   'STUB_DIR': str(tmp), 'TMPDIR': str(tmp)}
            # A file, not a pipe: a survivor must not make this test hang.
            with (tmp / 'output').open('w') as output:
                try:
                    status = subprocess.run(['sh', '-e', '-c', fragment], env=env, stdout=output,
                                            stderr=subprocess.STDOUT, timeout=10, check=False).returncode
                except subprocess.TimeoutExpired:
                    self.fail('the portal check hangs on a process that outlives the bus')
                finally:
                    if (tmp / 'survivor').exists():
                        subprocess.run(['kill', (tmp / 'survivor').read_text().strip()], check=False)
            stopped = (tmp / 'pkill').read_text() if (tmp / 'pkill').exists() else ''
            return status, (tmp / 'output').read_text(), stopped

    def test_arch_package_portal_check_survives_a_lingering_portal(self):
        methods = 'printf "%s(\\n" GetIdentity ResolveCollaborators SignIn'
        status, output, stopped = self.run_arch_portal_check(
            f'sleep 60 &\necho $! >"$STUB_DIR/survivor"\n{methods}')
        self.assertEqual(status, 0, output)
        self.assertEqual(stopped, '-x -f /usr/bin/tuna-portal-accounts\n')

    def test_arch_package_portal_check_fails_with_diagnostics(self):
        stop = '-x -f /usr/bin/tuna-portal-accounts\n'
        status, output, stopped = self.run_arch_portal_check('echo "node /"')
        self.assertEqual((status, stopped), (1, stop), output)
        self.assertIn('Accounts portal lacks GetIdentity', output)
        self.assertIn('node /', output)
        for code in (1, 124):
            with self.subTest(code=code):
                status, output, stopped = self.run_arch_portal_check(
                    f'echo partial; echo "no such name" >&2; exit {code}')
                self.assertEqual((status, stopped), (1, stop), output)
                self.assertIn('Accounts portal did not answer introspection within 60 s', output)
                self.assertIn('partial', output)
                self.assertIn('no such name', output)

    def test_nix_package_runs_the_smoke_on_the_flakes_own_app(self):
        # #1365: a package that does not start must not ship, so the lane
        # drives `nix run .#nested`'s launcher with the nested smoke proof,
        # on the committed lock, never on a cargo build of the checkout.
        job = self.jobs["nix-package"]
        self.assertEqual(self.needs(job), ["select-lanes"])
        steps = job["steps"]
        runs = [str(step.get("run", "")) for step in steps]
        build = next(i for i, run in enumerate(runs) if "nix build" in run)
        self.assertIn("--no-update-lock-file", runs[build])
        self.assertIn(".#nested", runs[build])
        self.assertIn("ln -sfn \"$nested/bin/tuna-nested\" nix-proof-bin/tuna-compositor", runs[build])
        self.assertTrue((ROOT / "flake.lock").is_file())
        proof = next(i for i, run in enumerate(runs) if "scripts/tuna-gtk-shell-proof --smoke-only" in run)
        self.assertLess(build, proof)
        self.assertEqual(steps[proof]["env"]["TUNA_PROOF_BIN_DIR"], "${{ github.workspace }}/nix-proof-bin")
        self.assertEqual(steps[proof]["env"]["TUNA_REQUIRE_PAM_WRAPPER"], "1")
        self.assertFalse(any("cargo build" in run for run in runs))
        # That proof names the GTK shell; the launcher's own choice is Runa.
        self.assertTrue(any("runa/nix nix-proof-bin/tuna-compositor" in run for run in runs[build:]))
        # The Nix release is checked against a digest before it runs as root.
        install = next(run for run in runs if "releases.nixos.org" in run)
        self.assertLess(install.index("sha256sum -c"), install.index("--daemon"))

    def test_gate_waits_for_every_job(self):
        gate = self.jobs["ci-gate"]
        # Every run but a cancelled (superseded) one: failed and skipped jobs
        # still reach the gate.
        self.assertEqual(gate.get("if"), "${{ !cancelled() }}")
        self.assertEqual(set(self.needs(gate)), set(self.jobs) - {"ci-gate", "pr-gate"})

    def test_no_lane_scripts_are_not_run_by_a_lane(self):
        # NO_LANE promises that editing a listed tool cannot change a lane's
        # result. Follow every script name mentioned by a lane job (and,
        # transitively, by the scripts it names; python modules by stem) and
        # fail if one of them is a NO_LANE file.
        # Jobs calling a reusable workflow run no script of this repository's
        # lanes: scripts/ci-select-workflows picks them.
        lane_jobs = {name: job for name, job in self.jobs.items()
                     if name not in ("check", "check-scripts", "check-lint", "select-lanes", "ci-gate", "pr-gate")
                     and "uses" not in job}
        tracked = subprocess.run(["git", "ls-files", "justfile", "scripts"], cwd=ROOT, check=True,
                                 capture_output=True, text=True).stdout.split()
        texts = {}
        for path in tracked:
            try:
                texts[path] = (ROOT / path).read_text(errors="ignore")
            except OSError:
                pass

        def mentioned(path, text):
            names = {Path(path).name}
            if path.endswith(".py"):
                stem = Path(path).stem
                names |= {stem, stem.replace("_", "-")}
            return any(name in text for name in names)

        reached, pending = set(), [json.dumps(lane_jobs)]
        while pending:
            text = pending.pop()
            for path, body in texts.items():
                if path not in reached and mentioned(path, text):
                    reached.add(path)
                    pending.append(body)
        reached_no_lane = sorted(path for path in reached
                                 if m.matches(path, m.NO_LANE) and path in texts
                                 and not m.matches(path, ["scripts/tests/*", "scripts/lib/*-tests.py"]))
        self.assertEqual(reached_no_lane, [])

    def test_lane_run_tests_select_their_lane(self):
        # #1108: every scripts/tests/ file a lane job names (by path or module
        # stem) must select that lane when edited. Direct mentions only: the
        # transitive walk above also crosses shared proof scripts, which would
        # claim far more lanes than run the file.
        tracked = subprocess.run(["git", "ls-files", "scripts/tests"], cwd=ROOT, check=True,
                                 capture_output=True, text=True).stdout.split()
        self.assertTrue(tracked)
        for name, job in self.jobs.items():
            lanes = m.job_lanes(name)
            # A job of several lanes names each lane's step after it.
            texts = ([(lane, json.dumps(job)) for lane in lanes] if len(lanes) == 1 else
                     [(step["id"], json.dumps(step)) for step in job.get("steps", []) if step.get("id") in lanes])
            for lane, text in texts:
                for path in tracked:
                    stem = Path(path).stem
                    if path.endswith(".py") and any(n in text for n in (path, stem, stem.replace("_", "-"))):
                        with self.subTest(job=name, lane=lane, test=path):
                            self.assertIn(lane, pr(path, size=0))

    def test_native_reference_artifacts_exist_only_off_pull_requests(self):
        # A pull request builds no paired reference leg (vm_matrix); the two
        # reference members that native-reference-context downloads are
        # produced on the other events.
        self.assertIn("pull_request", self.jobs["native-reference-context"]["if"])

    def test_select_lanes_takes_the_vm_matrix_from_the_selector(self):
        job = self.jobs["select-lanes"]
        self.assertEqual(job["outputs"]["vm_matrix"], "${{ steps.lanes.outputs.vm_matrix }}")
        step = next(step for step in job["steps"] if step.get("id") == "lanes")
        self.assertNotIn("vm_matrix=", step["run"])
        self.assertIn("scripts/ci-select-lanes --draft", step["run"])

    def test_only_the_top_of_a_stack_runs_proof_lanes(self):
        # A GitHub stack's lower pull requests run check alone (the draft
        # path); the top one holds the whole stack and picks its lanes from
        # the diff against the stack's base, not the branch below it.
        step = next(step for step in self.jobs["select-lanes"]["steps"] if step.get("id") == "lanes")
        self.assertEqual(step["env"]["STACK_SIZE"], "${{ github.event.pull_request.stack.size }}")
        self.assertIn('if [ "$STACK_POSITION" -lt "$STACK_SIZE" ]; then', step["run"])
        self.assertIn("BASE_SHA=$STACK_BASE_SHA", step["run"])
        self.assertLess(step["run"].index("BASE_SHA=$STACK_BASE_SHA"), step["run"].index('git fetch --no-tags --quiet origin "$BASE_SHA"'))

    def test_proof_lanes_can_move_to_the_merge_group(self):
        # CI_PROOF_LANES_AT=merge_group: a ready pull request runs the
        # queue's battery, and the merge group selects lanes from its diff
        # against the group's base as a pull request would. Jobs that must
        # not run in a group (the package image, the reference context
        # whose legs a pull request selection does not build) and the
        # self-hosted pool stay off it.
        step = next(step for step in self.jobs["select-lanes"]["steps"] if step.get("id") == "lanes")
        self.assertEqual(step["env"]["PROOF_LANES_AT"], "${{ vars.CI_PROOF_LANES_AT }}")
        self.assertEqual(step["env"]["MERGE_GROUP_BASE_SHA"], "${{ github.event.merge_group.base_sha }}")
        self.assertIn('if [ "$PROOF_LANES_AT" = merge_group ]; then', step["run"])
        # `main`: the pull request runs the queue's battery too, and the
        # group falls through to the selector's own fast battery.
        self.assertIn('if [ "$PROOF_LANES_AT" = main ] && [ "$GITHUB_EVENT_NAME" = pull_request ] && [ "$DRAFT" != true ]; then', step["run"])
        self.assertIn("scripts/ci-select-lanes --event merge_group >>", step["run"])
        self.assertIn('scripts/ci-select-lanes --event pull_request --changed - --base "$MERGE_GROUP_BASE_SHA"', step["run"])
        # The stack and draft decisions come first: a draft or a lower
        # stacked pull request still runs check alone.
        self.assertLess(step["run"].index("BASE_SHA=$STACK_BASE_SHA"), step["run"].index("$PROOF_LANES_AT"))
        for name in ("marlin-image", "native-reference-context"):
            self.assertIn("github.event_name != 'merge_group'", self.jobs[name]["if"], name)
        self.assertIn("github.event_name != 'merge_group'", self.jobs["journey"]["runs-on"])

    def test_parity_ledger_reads_every_vm_leg_assertion_file_it_cites(self):
        # The ledger cites V-AUTOTZ (marlin-vm-autotz), the V-ORCA-* gates
        # of the primary lifecycle leg (marlin-vm), the app-integration gates
        # (marlin-vm-integration) and the native colour capture gates
        # (native-colour): each leg's artifact must be
        # downloaded, passed with --assertions, and built whenever
        # parity-ledger runs.
        job = self.jobs["parity-ledger"]
        self.assertIn("marlin-vm", self.needs(job))
        downloads = {step["with"]["name"]: step["with"]["path"] for step in job["steps"]
                     if "actions/download-artifact" in str(step.get("uses", ""))
                     and "name" in step.get("with", {})}
        command = next(step["run"] for step in job["steps"] if "tuna-ledger check" in str(step.get("run", "")))
        inputs = re.findall(r"--assertions (\S+)", command)
        legs = {leg["artifact"] for leg in [*m.VM_PRIMARY, *m.VM_REFERENCES]}
        read = {name for name in downloads if name in legs}
        self.assertEqual(read, {"marlin-vm", "marlin-vm-integration", "marlin-vm-autotz", "marlin-vm-smartcard",
                                "native-colour", "native-explicit-sync", "marlin-vm-runa",
                                "marlin-vm-smartcard-runa"})
        # The colour leg's proof writes its assertions under its own profile;
        # the integration leg's boots each have their own directory.
        nested = {"native-colour": "colour/native-colour-capture/",
                  "marlin-vm-integration": "app-integration/"}
        for name in read:
            self.assertIn(f"{downloads[name]}/{nested.get(name, '')}assertions.txt", inputs, name)
        for event in ("pull_request", "push", "schedule", "workflow_dispatch"):
            built = {leg["artifact"] for leg in m.vm_matrix(event)["include"]}
            self.assertLessEqual(read, built, event)

    def test_parity_ledger_reads_every_sharded_proof_gate_it_cites(self):
        # A gate the ledger cites may run in one lane or several: the gtk-shell
        # and installed lanes both run G-LOCK-POWER-MENU, as a schema overlay
        # supplies its key on older hosts. Some file the job reads must hold it.
        job = self.jobs["parity-ledger"]
        paths = {step["with"].get("name", "gtk-shell"): step["with"]["path"] for step in job["steps"]
                 if "actions/download-artifact" in str(step.get("uses", ""))}
        command = next(step["run"] for step in job["steps"] if "tuna-ledger check" in str(step.get("run", "")))
        inputs = set(re.findall(r"--assertions (\S+)", command))
        recorded, read = set(), set()
        for line in (ROOT / "scripts/lib/tuna-proof-shards.manifest").read_text().splitlines():
            if line.startswith("#"):
                continue
            artifact, file, gate = line.split("\t")
            recorded.add(gate)
            if f"{paths.get(artifact)}/{file}" in inputs:
                read.add(gate)
        rows, errors = parity_ledger.load(ROOT / "docs/parity")
        self.assertEqual(errors, [])
        cited = {ref.split(":", 1)[1] for row in rows for ref in row["tests"]
                 if ref.startswith(("proof:", "journey:"))}
        self.assertIn("G-LOCK-POWER-MENU", cited)
        self.assertEqual((cited & recorded) - read, set())

    def test_lifecycle_and_integration_legs_run_each_vm_workload_exactly_once(self):
        # No coverage dropped by the split (#2057): the five-boot lifecycle,
        # the fresh-account journey and the app-integration boot each have one
        # step, on one leg, and both legs run whenever marlin-vm does.
        steps = self.jobs["marlin-vm"]["steps"]
        profiles = {leg["profile"] for leg in [*m.VM_PRIMARY, *m.VM_REFERENCES, *m.VM_REPORT_ONLY]}
        primary = {leg["profile"] for leg in m.VM_PRIMARY}

        def legs(step):
            condition = str(step["if"]).replace("matrix.profile", "github.event_name")
            return {profile for profile in profiles if evaluate(condition, profile)}
        workloads = {"--boots 5": "lifecycle", "--fresh-accounts": "integration",
                     "--app-integration": "integration"}
        for flag, profile in workloads.items():
            with self.subTest(flag=flag):
                owners = [step for step in steps if "scripts/tuna-vm-lane" in str(step.get("run", ""))
                          and re.search(rf"(?<!\S){flag}(?!\S)", step["run"])]
                self.assertEqual(len(owners), 1)
                self.assertEqual(legs(owners[0]), {profile})
                self.assertIn(profile, primary)
                # A failing workload fails its leg.
                self.assertNotIn("continue-on-error", owners[0])
                if profile == "integration":
                    # One boot failing never hides the other's result.
                    self.assertIn("!cancelled()", owners[0]["if"])
                    self.assertTrue(owners[0]["run"].startswith("test -f /mnt/vm/disk.raw && "))
                    self.assertEqual(owners[0]["env"]["PRODUCT_COMMIT"],
                                     "${{ steps.fresh-product.outputs.product_commit }}")
        # Only the report-only suite search may fail without failing the job.
        self.assertEqual(self.jobs["marlin-vm"]["continue-on-error"], "${{ matrix.profile == 'suite-search' }}")
        # The integration leg builds and admits the ordinary fixture image
        # itself, from this run's package.
        by_id = {step["id"]: step for step in steps if "id" in step}
        for name in ("native-base", "fresh-product", "build-fixture", "gdm51-overlay",
                     "inspect-image", "bind-image"):
            self.assertIn("matrix.profile == 'integration'", by_id[name]["if"], name)
        self.assertNotIn("integration", by_id["native-product"]["if"])
        self.assertEqual(by_id["bind-image"]["env"]["IMAGE_FIXTURE"],
                         "${{ (matrix.profile == 'integration' || matrix.profile == 'suite-search') "
                         "&& 'lifecycle' || matrix.profile }}")

    def test_the_suite_search_leg_reports_and_gates_nothing(self):
        # #1756: its own boot of the ordinary fixture image, built and
        # admitted as the integration leg's is; no other leg runs it and the
        # ledger never reads its artifact.
        steps = self.jobs["marlin-vm"]["steps"]
        owner = next(step for step in steps if "--profile suite-search" in str(step.get("run", "")))
        self.assertEqual(owner["if"], "matrix.profile == 'suite-search'")
        for flag in ("--require-kvm", "--boots 1", "--strip-image vm-lane-artifacts/strip-image.json"):
            self.assertIn(flag, owner["run"])
        by_id = {step["id"]: step for step in steps if "id" in step}
        for name in ("native-base", "fresh-product", "build-fixture", "gdm51-overlay",
                     "inspect-image", "bind-image"):
            self.assertIn("matrix.profile == 'suite-search'", by_id[name]["if"], name)
        self.assertNotIn("suite-search", json.dumps(self.jobs["parity-ledger"]))
        self.assertEqual(self.jobs["marlin-vm"]["permissions"], {"contents": "read", "actions": "read"})

    def test_the_settings_probe_records_and_gates_nothing(self):
        # #1206: a second boot on the automatic-timezone leg, after its required
        # one, that can neither fail the leg nor reach the ledger.
        steps = self.jobs["marlin-vm"]["steps"]
        runs = [str(step.get("run", "")) for step in steps]
        (index,) = [i for i, run in enumerate(runs) if "--settings-probe" in run]
        self.assertGreater(index, next(i for i, run in enumerate(runs) if "--profile autotz" in run))
        self.assertLess(index, next(i for i, step in enumerate(steps)
                                    if "actions/upload-artifact" in str(step.get("uses", ""))))
        probe = steps[index]
        self.assertEqual(probe["if"], "${{ !cancelled() && matrix.profile == 'autotz' }}")
        self.assertIs(probe["continue-on-error"], True)
        self.assertLessEqual(probe["timeout-minutes"], 15)
        self.assertIn("--out vm-lane-artifacts/settings-probe", probe["run"])
        self.assertNotIn("settings-probe", json.dumps(self.jobs["parity-ledger"]))

    def test_vm_matrix_names_the_artifacts_the_vm_job_uploads(self):
        uploads = m._upload_names(self.jobs["marlin-vm"])
        self.assertIn("${{ matrix.artifact }}", uploads)
        self.assertEqual(self.jobs["marlin-vm"]["strategy"]["matrix"],
                         "${{ fromJSON(needs.select-lanes.outputs.vm_matrix) }}")

    @unittest.skipUnless(shutil.which("jq"), "needs jq")
    def test_only_a_run_whose_jobs_really_ran_makes_the_next_push_light(self):
        selector = next(step for step in self.jobs["select-lanes"]["steps"] if step.get("id") == "lanes")["run"]
        snippet = selector[selector.index("PUSH_BATTERY=full"):]
        snippet = snippet[:snippet.index('if [ "$DRAFT" = true ]')]
        job = lambda conclusion, count: [{"conclusion": conclusion}] * count
        light = job("success", 7) + job("skipped", 38)
        full = job("success", 24) + job("failure", 9) + job("skipped", 19)
        running = job("success", 7) + job(None, 27) + job("skipped", 19)

        def battery(runs, broken=False, window=None):
            """The battery a push picks after `runs`, newest first. With
            `window` (CI_PUSH_BATTERY_WINDOW_HOURS), also the hours it asked for."""
            with tempfile.TemporaryDirectory() as tmp:
                tmp = Path(tmp)
                ids = [{"id": 100 + n} for n in range(len(runs))]
                # `gh api URL --jq FILTER`, serving one page as GitHub does.
                (tmp / "gh").write_text(f"""#!/usr/bin/env python3
import json, re, subprocess, sys
if {broken}: sys.exit(1)
url, query = sys.argv[2], sys.argv[4]
open({str(tmp / "urls")!r}, "a").write(url + "\\n")
size = int(re.search(r"per_page=(\\d+)", url)[1])
runs, jobs = json.load(open({str(tmp / "data")!r}))
found = re.search(r"/runs/(\\d+)/jobs", url)
items = jobs[int(found[1]) - 100] if found else runs
page = {{"total_count": len(items), "jobs" if found else "workflow_runs": items[:size]}}
sys.exit(subprocess.run(["jq", "-r", query], input=json.dumps(page), text=True).returncode)
""")
                (tmp / "gh").chmod(0o755)
                (tmp / "data").write_text(json.dumps([ids, runs]))
                env = {**os.environ, "PATH": f"{tmp}:{os.environ['PATH']}", "GITHUB_EVENT_NAME": "push",
                       "GITHUB_RUN_ID": "1", "REPO": "o/r", "GITHUB_STEP_SUMMARY": str(tmp / "summary")}
                env.pop("PUSH_WINDOW_HOURS", None)
                if window is not None:
                    env["PUSH_WINDOW_HOURS"] = window
                started = datetime.now(timezone.utc)
                done = subprocess.run(
                    ["bash", "-euo", "pipefail", "-c", snippet + '\necho "$PUSH_BATTERY"'],
                    env=env, capture_output=True, text=True, check=True)
                if window is None:
                    return done.stdout.strip()
                since = re.search(r"created=>=([0-9T:-]+)Z", (tmp / "urls").read_text())[1]
                since = datetime.fromisoformat(since).replace(tzinfo=timezone.utc)
                return round((started - since).total_seconds() / 3600)

        self.assertEqual(battery([]), "full")
        self.assertEqual(battery([light] * 3), "full")
        self.assertEqual(battery([[], light, full]), "light")
        self.assertEqual(battery([running]), "light")
        # A busy three hours: the full run is far down the list.
        self.assertEqual(battery([light] * 40 + [full]), "light")
        self.assertEqual(battery([full], broken=True), "full")
        # #3672: the window is a repository variable, 3 hours unless it is set
        # to a number; anything else must not fail the step.
        step = next(step for step in self.jobs["select-lanes"]["steps"] if step.get("id") == "lanes")
        self.assertEqual(step["env"].get("PUSH_WINDOW_HOURS"), "${{ vars.CI_PUSH_BATTERY_WINDOW_HOURS }}")
        for window, hours in (("", 3), ("12", 12), ("0", 0), ("-1", 3), ("6h", 3), ("99999999999", 3)):
            with self.subTest(window=window):
                self.assertEqual(battery([], window=window), hours)

    def test_core_consumer_jobs_follow_one_selection_inside_the_marlin_vm_lane(self):
        consumer = ("core-apps-image", "core-apps-leg", "native-core-apps")
        for name in consumer:
            self.assertEqual(m.WORKFLOW_JOB_LANE[name], "marlin-vm")
            self.assertIn("needs.select-lanes.outputs.core_apps == 'true'", self.jobs[name]["if"])
        # Reusable workflows called with `uses` are routed by
        # ci-select-workflows, not owned by a lane (main's merge queue).
        lane_jobs = {name for name, job in self.jobs.items() if "uses" not in job}
        self.assertEqual({name for name in lane_jobs if m.job_lanes(name)},
                         lane_jobs - m.WORKFLOW_ALWAYS_ON_JOBS - {"select-lanes", "runa-tests"})
        selector = next(step for step in self.jobs["select-lanes"]["steps"] if step.get("id") == "lanes")["run"]
        # Every case, a draft pull request included, takes core_apps from the
        # script, and no marlin-vm leg is a Core consumer.
        self.assertEqual(selector.count('scripts/ci-select-lanes --push-battery "$PUSH_BATTERY" >> "$GITHUB_OUTPUT"')
                         + selector.count('--base "$BASE_SHA" >> "$GITHUB_OUTPUT"')
                         + selector.count('scripts/ci-select-lanes --draft >> "$GITHUB_OUTPUT"'), 3)
        self.assertNotIn('core_apps=', selector)
        for event in ('pull_request', 'push'):
            self.assertNotIn('core', json.dumps(m.vm_matrix(event)))

    def test_explicit_sync_paths_select_marlin_vm_and_arch_package(self):
        for run in range(len(m.ROTATION)):
            for path in ("crates/compositor/src/explicit_sync.rs",
                         "scripts/tuna-explicit-sync-vm",
                         "scripts/tuna-explicit-sync-build",
                         "scripts/tuna-protocol-xml-stage",
                         "scripts/lib/explicit_sync_vm.py",
                         "scripts/lib/tuna-explicit-sync-guest.py",
                         "scripts/lib/tuna-explicit-sync-client.c",
                         "packaging/marlin/vm-lane/Containerfile.explicit-sync"):
                with self.subTest(path=path, run=run):
                    selected = pr(path, run=run, size=0)
                    self.assertIn("marlin-vm", selected)
                    self.assertIn("arch-package", selected)

    def test_the_protocol_clients_select_their_installed_session_lane(self):
        # V-PROTOCOL-CLIENTS and V-VIEWPORTER run protocol-probe, and
        # V-SHORTCUT-INHIBIT shortcut-inhibit-client, in the marlin-vm
        # integration leg, and D-TOPLEVEL-DRAG-MONITOR runs protocol-probe in
        # hotplug; their nested gates keep every lane a compositor example
        # selects.
        lanes = {"protocol-probe": {"gtk-shell", "arch-package", "marlin-vm", "hotplug"},
                 "shortcut-inhibit-client": {"gtk-shell", "arch-package", "marlin-vm"}}
        for run in range(len(m.ROTATION)):
            for name, expected in lanes.items():
                with self.subTest(run=run, client=name):
                    selected = pr(f"crates/compositor/examples/{name}.rs", run=run, size=0)
                    self.assertLessEqual(set(pr("crates/compositor/examples/unlisted.rs", run=run, size=0)),
                                         set(selected))
                    self.assertLessEqual(expected, set(selected))
            with self.subTest(run=run):
                self.assertIn("marlin-vm", pr("packaging/marlin/vm-lane/Containerfile.protocol-clients",
                                              run=run, size=0))

    def test_night_light_geoclue_feed_selects_its_live_daemon_lane(self):
        # V-NIGHT-LIGHT-GEOCLUE (marlin-vm-autotz) alone runs a real GeoClue (#1204).
        for run in range(len(m.ROTATION)):
            with self.subTest(run=run):
                self.assertIn("marlin-vm", pr("crates/compositor/src/night_light_geoclue.rs",
                                              run=run, size=0))

    def test_only_full_runs_get_their_own_concurrency_group(self):
        # GitHub keeps one pending run per group and replaces the older one,
        # so a push to main cancelled a waiting nightly or dispatched run
        # that shared main's group (#2140, #2174).
        concurrency = yaml.safe_load((ROOT / ".github/workflows/ci.yml").read_text())["concurrency"]
        group = concurrency["group"]
        shared = "${{ github.workflow }}-${{ github.ref }}"
        self.assertTrue(group.startswith(shared), group)
        own = re.fullmatch(r"\$\{\{ (.+) && format\('-\{0\}', github\.run_id\) \|\| '' \}\}",
                           group.removeprefix(shared))
        self.assertIsNotNone(own, group)
        for event, expected in (("schedule", True), ("workflow_dispatch", True), ("push", False),
                                ("pull_request", False), ("merge_group", False)):
            with self.subTest(event=event):
                self.assertEqual(evaluate(own[1], event), expected)
        # A push to main must not cancel the main run in progress either.
        self.assertEqual(concurrency["cancel-in-progress"], "${{ github.ref != 'refs/heads/main' }}")

    def test_the_merge_queue_gets_its_required_check(self):
        # A repository rule requiring ci-gate from the merge queue holds
        # every queued pull request until this workflow reports on the
        # merge group; a workflow that does not trigger on it never does.
        # PyYAML reads the key `on` as True.
        workflow = yaml.safe_load((ROOT / ".github/workflows/ci.yml").read_text())
        triggers = workflow.get("on", workflow.get(True))
        self.assertIn("merge_group", triggers)
        # The job reporting "ci-gate" for a merge group (pr-gate) must run
        # for the event. check, which a merge group runs, takes GitHub-hosted
        # ubuntu-24.04 (never a self-hosted slot).
        self.assertEqual(self.jobs["ci-gate"]["if"], "${{ !cancelled() }}")
        self.assertTrue(evaluate(self.jobs["pr-gate"]["if"], "merge_group"))
        self.assertEqual(evaluate(self.jobs["pr-gate"]["name"], "merge_group"), "ci-gate")
        for name in ("check", "check-scripts", "check-lint"):
            self.assertIn("github.event_name != 'merge_group'", self.jobs[name]["runs-on"])
            self.assertTrue(self.jobs[name]["runs-on"].endswith("|| 'ubuntu-24.04' }}"))
        # Canonical media is compared with the group's base, not with a
        # pull request base or a push's previous head, neither of which a
        # merge group has.
        media = next(s for s in self.jobs["check-scripts"]["steps"]
                     if "MEDIA_BASE_SHA" in (s.get("env") or {}))
        self.assertIn("github.event.merge_group.base_sha", media["env"]["MEDIA_BASE_SHA"])

    def test_journey_installs_gsd_xsettings_for_the_x11_frame_gates(self):
        # tuna-x11-frames-proof.sh runs the distribution's gsd-xsettings;
        # the self-hosted image has it, a hosted ubuntu-26.04 runner (bot
        # pull requests) only if the job installs it.
        assert "gsd-xsettings" in (ROOT / "scripts/lib/tuna-x11-frames-proof.sh").read_text()
        installs = [str(s.get("run", "")) for s in self.jobs["journey-shard"]["steps"] if "apt-get" in str(s.get("run", ""))]
        self.assertTrue(any(" gnome-settings-daemon " in run for run in installs))

    def test_orca_speech_installs_pil_for_the_greeter_fixtures(self):
        # tuna-greeter-proof draws its avatar fixture with PIL; hosted
        # runners lack python3-pil unless the job installs it.
        assert "from PIL import" in (ROOT / "scripts/tuna-greeter-proof").read_text()
        installs = [str(s.get("run", "")) for s in self.jobs["orca-speech"]["steps"] if "apt-get" in str(s.get("run", ""))]
        self.assertTrue(any(" python3-pil " in run for run in installs))

    def test_check_scripts_installs_imagemagick_for_the_icon_pixel_tests(self):
        # HeldIconPixels runs the gate's own `convert`; hosted runners lack
        # ImageMagick unless the job installs it.
        installs = [str(s.get("run", "")) for s in self.jobs["check-scripts"]["steps"] if "apt-get" in str(s.get("run", ""))]
        self.assertTrue(any("imagemagick" in run.split() for run in installs))

    def test_gtk_shell_slices_run_on_binaries_this_job_built(self):
        # The slices run when an unrelated earlier step failed and skipped
        # the full proof, whose build used to be the only one: they then
        # launched a compositor with no tuna-shell-gtk and all failed
        # A11Y-PANEL. Their binaries come from a build step of their own.
        steps = self.jobs["gtk-shell-shard"]["steps"]
        build = [s.get("id") for s in steps].index("proof-binaries")
        self.assertEqual(steps[build].get("if"), "${{ !cancelled() }}")
        proof = (ROOT / "scripts/tuna-gtk-shell-proof").read_text()
        packages = "-p tuna-compositor -p tuna-wallpaper-svg -p tuna-shell-gtk -p tuna-shell-host"
        self.assertIn(packages, steps[build]["run"])
        self.assertIn(packages, proof)
        full = next(i for i, s in enumerate(steps)
                    if s.get("run", "").strip()
                    == 'scripts/tuna-gtk-shell-proof --shard "$GTK_SHELL_SHARD" --artifacts gtk-shell-artifacts')
        self.assertEqual(steps[full]["env"]["GTK_SHELL_SHARD"], "${{ matrix.shard }}")
        self.assertLess(build, full)
        slices = [(i, s) for i, s in enumerate(steps) if "TUNA_PROOF_BIN_DIR" in (s.get("env") or {})]
        self.assertGreaterEqual(len(slices), 5)
        for index, step in slices:
            with self.subTest(step=step.get("name")):
                self.assertGreater(index, build)
                self.assertRegex(step.get("if"),
                                 r"^\$\{\{ matrix\.shard == [1-5] && !cancelled\(\) "
                                 r"&& steps\.proof-binaries\.outcome == 'success' \}\}$")

    def test_a_merge_group_runs_only_jobs_whose_needs_it_runs(self):
        # Every lane job is gated on its lane; on a merge group only
        # select-lanes, check, the smoke and the two gates run, and none of
        # them waits on a job
        # the group skips (a skipped need skips the job).
        # The reusable workflows ci.yml calls are selected by path, not lane.
        lanes = m.select("merge_group", 0, 2, [])[0]
        pattern = r"contains\(fromJSON\(needs\.select-lanes\.outputs\.lanes\), '([^']+)'\)"
        running = set()
        for name, job in self.jobs.items():
            if name == "gate":
                running.add(name)  # every event (ScheduleGate)
                continue
            if "uses" in job:
                # Called workflows need only select-lanes; which events run
                # them is in ci-select-workflows-tests.py.
                self.assertEqual(job["needs"], "select-lanes", name)
                continue
            if name == "runa-tests":
                # Selected by path too (test_the_required_gate_holds_red_runa_tests).
                self.assertEqual(job["needs"], "select-lanes", name)
                continue
            gated = re.findall(pattern, str(job.get("if", "")))
            if name not in ("select-lanes", "check", "check-scripts", "check-lint", "ci-gate", "pr-gate"):
                self.assertTrue(gated, f"{name} runs whatever the selection")
            if name == "pr-gate" and not evaluate(job["if"], "merge_group"):
                continue
            if not gated or any(lane in lanes for lane in gated):
                running.add(name)
        self.assertEqual(running, {"gate", "select-lanes", "check", "check-scripts", "check-lint", "gtk-shell-smoke",
                                   "ci-gate", "pr-gate"})
        for name in running - {"ci-gate", "pr-gate"}:
            self.assertLessEqual(set(self.needs(self.jobs[name])), running, name)

    def test_the_smoke_runs_its_slice_on_gtk_shells_setup(self):
        job = self.jobs["gtk-shell-smoke"]
        # Beside check, so the queue waits for the longer of the two.
        self.assertEqual(self.needs(job), ["select-lanes"])
        runs = [str(step.get("run", "")) for step in job["steps"]]
        self.assertTrue(any("scripts/tuna-gtk-shell-proof --smoke-only" in run for run in runs))
        self.assertIn("--smoke-only)", (ROOT / "scripts/tuna-gtk-shell-proof").read_text())
        gtk = self.jobs["gtk-shell-shard"]["steps"]
        for step in job["steps"]:
            if "apt-get" in str(step.get("run", "")) or "Ubuntu archive" in str(step.get("name", "")):
                self.assertIn(step, gtk)
        cache = next(s for s in job["steps"] if "rust-cache" in str(s.get("uses", "")))
        gtk_cache = next(s for s in gtk if "rust-cache" in str(s.get("uses", "")))
        # Restore the cache the gtk-shell shards share.
        self.assertEqual(cache["with"]["shared-key"], gtk_cache["with"]["shared-key"])
        self.assertTrue(cache["with"]["shared-key"].endswith("-gtk-shell"))
        self.assertEqual(cache["with"]["save-if"], "false")

    def test_desktop_proofs_keep_each_proof_and_artifact(self):
        for old in ("app-content", "scroll-proof"):
            self.assertNotIn(old, self.jobs)
        job = self.jobs["desktop-proofs"]
        steps = job["steps"]
        runs = [str(step.get("run", "")) for step in steps]

        def index(command):
            return next(i for i, run in enumerate(runs) if command in run)
        # Beside check. Both proofs reuse one build, which has a step of its
        # own so that a cold cache does not eat into a proof's timeout.
        self.assertEqual(self.needs(job), ["select-lanes"])
        build = index("cargo build --locked -p tuna-compositor -p tuna-shell-gtk")
        for command in ("scripts/tuna-app-content --artifacts", "scripts/tuna-scroll-proof --artifacts"):
            step = steps[index(command)]
            with self.subTest(command=command):
                self.assertGreater(index(command), build)
                self.assertEqual(step.get("if"),
                                 "${{ !cancelled() && steps.desktop-deps.outcome == 'success' }}")
                self.assertEqual(step["env"]["CARGO_TARGET_DIR"], steps[build]["env"]["CARGO_TARGET_DIR"])
        self.assertLessEqual({"app-content-shots", "scroll-proof-shots"}, set(m._upload_names(job)))

    def test_the_identity_binding_proof_reaches_the_ledger(self):
        job = self.jobs["desktop-proofs"]
        step = next(s for s in job["steps"] if "-p tuna-identityd" in str(s.get("run", "")))
        for gate in ("G-IDENTITY-DEVICE-SIGNED pass", "G-IDENTITY-TAMPER pass",
                     "G-IDENTITY-ACCOUNT pass", "G-IDENTITY-APP-KEY pass"):
            self.assertIn(gate, step["run"])
        # The live proof appends to the same file before it is uploaded.
        live = next(i for i, s in enumerate(job["steps"])
                    if "scripts/tuna-identity-live-proof" in str(s.get("run", "")))
        self.assertIn('--assertions "$RUNNER_TEMP/identity/assertions.txt"', job["steps"][live]["run"])
        self.assertLess(job["steps"].index(step), live)
        self.assertEqual(job["steps"][live + 1]["with"]["name"], "identity")
        self.assertIn("identity", m._upload_names(job))
        ledger = self.jobs["parity-ledger"]["steps"]
        self.assertIn("identity", [s.get("with", {}).get("name") for s in ledger])
        self.assertTrue(any("--assertions ledger-in/identity/assertions.txt" in str(s.get("run", ""))
                            for s in ledger))

    def test_the_agent_screen_sandbox_reaches_the_ledger(self):
        job = self.jobs["desktop-proofs"]
        step = next(s for s in job["steps"] if "tuna-agent-screen-proof" in str(s.get("run", "")))
        self.assertIn("accounts-deps", step["if"])  # which installs bubblewrap
        self.assertIn("agent-screen", m._upload_names(job))
        ledger = self.jobs["parity-ledger"]["steps"]
        self.assertIn("agent-screen", [s.get("with", {}).get("name") for s in ledger])
        self.assertTrue(any("--assertions ledger-in/agent-screen/assertions.txt" in str(s.get("run", ""))
                            for s in ledger))

    def test_the_accounts_portal_proof_reaches_the_ledger(self):
        job = self.jobs["desktop-proofs"]
        step = next(s for s in job["steps"] if "tuna-accounts-portal-proof" in str(s.get("run", "")))
        self.assertIn("cargo build --locked -p tuna-portal-accounts", step["run"])
        self.assertIn("accounts-portal", m._upload_names(job))
        ledger = self.jobs["parity-ledger"]["steps"]
        self.assertIn("accounts-portal", [s.get("with", {}).get("name") for s in ledger])
        self.assertTrue(any("--assertions ledger-in/accounts-portal/assertions.txt" in str(s.get("run", ""))
                            for s in ledger))

    def test_the_installed_flatpak_proof_reaches_the_ledger(self):
        # #2457: the Accounts portal with a real Flatpak, dialog and browser.
        job = self.jobs["desktop-proofs"]
        step = next(s for s in job["steps"] if "tuna-accounts-flatpak-proof" in str(s.get("run", "")))
        self.assertIn("-p tuna-portal-accounts", step["run"])
        self.assertIn("--browser", step["run"])
        self.assertIn("accounts-flatpak", m._upload_names(job))
        ledger = self.jobs["parity-ledger"]["steps"]
        self.assertIn("accounts-flatpak", [s.get("with", {}).get("name") for s in ledger])
        self.assertTrue(any("--assertions ledger-in/accounts-flatpak/assertions.txt" in str(s.get("run", ""))
                            for s in ledger))

    def test_the_cloud_drive_flatpak_proof_reaches_the_ledger(self):
        # ADR 0020 3g-1: the mounted drive in an installed Flatpak, on the
        # hosted runner that has /dev/fuse (desktop-proofs' container pods
        # have none), with the nested session's packages.
        job = self.jobs["clouddrive-mount"]
        self.assertEqual(job["runs-on"], "ubuntu-24.04")
        step = next(s for s in job["steps"] if "tuna-clouddrive-flatpak-proof" in str(s.get("run", "")))
        self.assertIn("--example flatpak-proof-app", step["run"])
        self.assertIn("--example flatpak-proof-server", step["run"])
        deps = next(s for s in job["steps"] if s.get("id") == "clouddrive-flatpak-deps")
        for package in ("flatpak", "xdg-desktop-portal", "xdg-desktop-portal-gtk", "bubblewrap"):
            self.assertIn(package, deps["run"].split())
        # tuna-agent's session starts the accessibility bus (at-spi2-core) and
        # every Proof.shot runs scrot; the job's check-apt list has neither,
        # and this step installs without recommends.
        for package in ("at-spi2-core", "scrot", "fonts-cantarell", "python3-pyatspi"):
            self.assertIn(package, deps["run"].split())
        self.assertIn("/dev/fuse", deps["run"])
        self.assertIn("clouddrive-flatpak", m._upload_names(job))
        # No job on the container fleet runs it.
        for name, other in self.jobs.items():
            if name != "clouddrive-mount":
                self.assertFalse(any("tuna-clouddrive-flatpak-proof" in str(s.get("run", ""))
                                     for s in other.get("steps", [])), name)
        ledger = self.jobs["parity-ledger"]["steps"]
        self.assertIn("clouddrive-flatpak", [s.get("with", {}).get("name") for s in ledger])
        self.assertTrue(any("--assertions ledger-in/clouddrive-flatpak/assertions.txt" in str(s.get("run", ""))
                            for s in ledger))
        self.assertIn("clouddrive-mount", self.jobs["parity-ledger"]["needs"])

    def test_python_packages_are_installed_by_hash(self):
        # What a workflow step fetches from PyPI runs on the runner, and
        # Playwright's --with-deps runs apt as root: only the reviewed files
        # may be installed, and no source package, whose build would fetch
        # unhashed build requirements.
        installs = [line for job in self.jobs.values() for step in job.get("steps", [])
                    for line in str(step.get("run", "")).replace("\\\n", " ").splitlines()
                    if re.search(r"\bpip3?\"? install\b", line)]
        self.assertTrue(installs)
        for line in installs:
            with self.subTest(line=line):
                self.assertIn("--require-hashes", line)
                self.assertIn("--only-binary=:all:", line)
                name = re.search(r"-r (\S+)$", line.strip())
                self.assertTrue(name, "only a requirements file is installed")
                text = (ROOT / name[1]).read_text().replace("\\\n", " ")
                pins = [pin for pin in text.splitlines() if pin.strip() and not pin.lstrip().startswith("#")]
                self.assertTrue(pins)
                for pin in pins:
                    self.assertRegex(pin, r"^[\w.-]+==[\w.]+(\s+--hash=sha256:[0-9a-f]{64})+\s*$")

    def test_the_grid_cancel_comparison_starts_after_check(self):
        # Its admission requires this run attempt's check to have succeeded
        # (#2102): `needs: check`, in the job the contract admits.
        job = self.jobs["grid-cancel-comparison"]
        self.assertEqual(self.needs(job), ["select-lanes", "check"])
        self.assertEqual(job["if"].replace("needs.check.result == 'success' && ", ""),
                         self.jobs["desktop-proofs"]["if"])
        self.assertIn("needs.check.result == 'success'", job["if"])
        self.assertEqual(job["permissions"], {"actions": "read", "contents": "read"})
        runs = [str(step.get("run", "")) for step in job["steps"]]
        for command in ("scripts/gtk-atspi-root-proof --artifacts",
                        "scripts/tuna-grid-cancel-comparison --artifacts"):
            self.assertEqual(sum(command in run for run in runs), 1, command)
        self.assertIn("grid-cancel-comparison", m._upload_names(job))
        contract = (ROOT / "scripts/lib/grid_cancel_comparison.py").read_text()
        self.assertIn('\nJOB = "grid-cancel-comparison"\n', contract)
        # It still holds the ledger and the aggregate gate.
        self.assertIn("grid-cancel-comparison", self.needs(self.jobs["parity-ledger"]))
        self.assertIn("needs.grid-cancel-comparison.result == 'success'", self.jobs["parity-ledger"]["if"])
        self.assertIn("grid-cancel-comparison", self.needs(self.jobs["ci-gate"]))

    def test_the_vm_jobs_wait_for_the_check_jobs_on_a_pull_request(self):
        # A pull request whose checks failed starts no VM runner (#2055);
        # every other event runs the VM jobs whatever the checks' result.
        clause = ("(github.event_name != 'pull_request' || (needs.check.result == 'success' && "
                  "needs.check-scripts.result == 'success' && needs.check-lint.result == 'success'))")
        checks = {"check", "check-scripts", "check-lint"}
        for name in ("marlin-vm", "core-apps-image"):
            with self.subTest(job=name):
                job = self.jobs[name]
                self.assertLessEqual(checks, set(self.needs(job)))
                self.assertIn("!cancelled() && ", job["if"])
                self.assertIn(" && " + clause + " && ", job["if"])
                # Outside the clause, nothing asks for a check's result.
                self.assertNotIn("needs.check", job["if"].replace(clause, ""))
        # The packages overlap check, and the shards start beside it.
        for name in ("arch-package", "gdm51-native-package", "journey-shard", "gtk-shell-shard"):
            with self.subTest(job=name):
                self.assertFalse(checks & set(self.needs(self.jobs[name])))

    def test_no_job_polls_the_api_for_another_job(self):
        # A polling step holds a runner slot while it waits (#2102); a job
        # that needs another's result lists it in `needs:`.
        for name, job in self.jobs.items():
            for step in job.get("steps", []):
                run = str(step.get("run", ""))
                with self.subTest(job=name, step=step.get("name")):
                    self.assertFalse("gh api" in run and re.search(r"\bsleep\b", run))
        # The authentication admission in gtk-shell requires check's success.
        self.assertEqual(self.needs(self.jobs["gtk-shell"]), ["select-lanes", "check", "gtk-shell-shard"])

    def test_package_proofs_run_each_lane_alone(self):
        # #2144: five lanes on the Arch package share one job. Each keeps its
        # selection, time limit, artifact and verdict, and runs when an
        # earlier lane failed.
        self.assertFalse(set(PACKAGE_LANES) & set(self.jobs))
        job = self.jobs["package-proofs"]
        self.assertEqual(m.job_lanes("package-proofs"), set(PACKAGE_LANES))
        self.assertEqual(set(self.needs(job)), {"select-lanes", "arch-package"})

        def selected(lane):
            return f"contains(fromJSON(needs.select-lanes.outputs.lanes), '{lane}')"
        self.assertEqual(job["if"], "${{ !cancelled() && needs.select-lanes.result == 'success' "
                                    "&& needs.arch-package.result == 'success' && ("
                                    + " || ".join(selected(lane) for lane in PACKAGE_LANES) + ") }}")
        steps = job["steps"]
        proofs = {step["id"]: step for step in steps if step.get("id") in PACKAGE_LANES}
        self.assertEqual(list(proofs), PACKAGE_LANES)
        self.assertGreater(job["timeout-minutes"], sum(step["timeout-minutes"] for step in proofs.values()))
        ledger = self.jobs["parity-ledger"]
        self.assertIn("package-proofs", self.needs(ledger))
        commands = ("tuna-portal-security", "tuna-remote-security", "tuna-niri-compare",
                    "tuna-blur-parity", "tuna-session-restore-gtk-proof")
        for lane, command in zip(PACKAGE_LANES, commands):
            with self.subTest(lane=lane):
                step = proofs[lane]
                self.assertEqual(step["if"], "${{ !cancelled() && steps.candidate.outcome == 'success' && "
                                             + selected(lane) + " }}")
                self.assertIn(f"scripts/{command} --candidate", step["run"])
                self.assertNotIn("continue-on-error", step)
                upload = next(s for s in steps if s.get("with", {}).get("name") == lane)
                self.assertGreater(steps.index(upload), steps.index(step))
                self.assertEqual(upload["if"], "${{ always() && " + selected(lane) + " }}")
                self.assertEqual(job["outputs"][lane], "${{ steps." + lane + ".outcome }}")
                # The ledger waits on the lanes it cites, not on niri's.
                self.assertEqual(f"needs.package-proofs.outputs.{lane} == 'success'" in ledger["if"],
                                 lane in m.NEEDS["parity-ledger"])
        self.assertNotIn("needs.package-proofs.result", ledger["if"])


class FastRequiredGate(unittest.TestCase):
    """A pull request merges on a ci-gate that waits only for select-lanes
    and check: the proof lanes report as "proof-lanes"."""

    EVENTS = ("pull_request", "merge_group", "push", "schedule", "workflow_dispatch")

    def setUp(self):
        self.jobs = yaml.safe_load((ROOT / ".github/workflows/ci.yml").read_text())["jobs"]

    def reported_name(self, job_id, event, check_on_github=""):
        job = self.jobs[job_id]
        if not evaluate(job["if"], event, check_on_github):
            return None
        return evaluate(job["name"], event) if "name" in job else job_id

    def test_each_event_reports_exactly_one_ci_gate(self):
        for event in self.EVENTS:
            for flag in ("", "true"):
                with self.subTest(event=event, check_on_github=flag):
                    # Other jobs report under their id, never "ci-gate".
                    candidates = [job for job, body in self.jobs.items()
                                  if job == "ci-gate" or "ci-gate" in str(body.get("name", ""))]
                    named = [job for job in candidates
                             if self.reported_name(job, event, flag) == "ci-gate"]
                    expected = "pr-gate" if event in ("pull_request", "merge_group") else "ci-gate"
                    self.assertEqual(named, [expected])
        # The full aggregator keeps its name where tuna-beta-plan and
        # vm_release.py read it, and reports as proof-lanes elsewhere.
        for event in ("pull_request", "merge_group"):
            self.assertEqual(self.reported_name("ci-gate", event), "proof-lanes")
        # pr-gate's own name never collides with ci-gate on the events
        # that skip it (a skipped job still reports a check run).
        for event in ("push", "schedule", "workflow_dispatch"):
            self.assertEqual(evaluate(self.jobs["pr-gate"]["name"], event), "pr-gate")

    def test_a_core_apps_only_run_reports_no_ci_gate(self):
        # tuna-beta-plan accepts a commit on a green "ci-gate"; a run of the
        # Core legs alone must not supply one.
        gate, required = self.jobs["ci-gate"], self.jobs["pr-gate"]
        self.assertEqual(evaluate(gate["name"], "workflow_dispatch", core_apps_only=True), "core-apps-gate")
        self.assertEqual(evaluate(gate["name"], "workflow_dispatch"), "ci-gate")
        self.assertFalse(evaluate(required["if"], "workflow_dispatch", core_apps_only=True))
        # The input is empty on every other event.
        for event, name in (("push", "ci-gate"), ("schedule", "ci-gate"),
                            ("pull_request", "proof-lanes"), ("merge_group", "proof-lanes")):
            self.assertEqual(evaluate(gate["name"], event, core_apps_only=""), name, event)

    def test_a_sound_gates_only_run_reports_no_ci_gate(self):
        for job in self.jobs.values():
            name = str(job.get("name", ""))
            if "-gate'" in name:
                self.assertNotEqual(evaluate(name, "workflow_dispatch", sound_gates_only=True), "ci-gate")
        gate, required = self.jobs["ci-gate"], self.jobs["pr-gate"]
        self.assertEqual(evaluate(gate["name"], "workflow_dispatch", sound_gates_only=True), "sound-gates-gate")
        self.assertFalse(evaluate(required["if"], "workflow_dispatch", sound_gates_only=True))
        # Both inputs fail select-lanes; that run is no full one either.
        self.assertNotEqual(evaluate(gate["name"], "workflow_dispatch", core_apps_only=True, sound_gates_only=True),
                            "ci-gate")
        for event, name in (("push", "ci-gate"), ("schedule", "ci-gate"),
                            ("pull_request", "proof-lanes"), ("merge_group", "proof-lanes")):
            self.assertEqual(evaluate(gate["name"], event, core_apps_only="", sound_gates_only=""), name, event)

    def test_the_required_gate_waits_only_for_selection_check_ratchet_and_runas_tests(self):
        gate = self.jobs["pr-gate"]
        self.assertEqual(set(gate["needs"]), {"select-lanes", "check", "check-scripts", "check-lint",
                                              "gtk-shell-smoke", "ratchet", "runa-tests"})
        self.assertNotIn("pr-gate", {need for job in self.jobs.values() for need in
                                     ([job["needs"]] if isinstance(job.get("needs"), str) else job.get("needs", []))})
        self.assertLessEqual(gate["timeout-minutes"], 5)

    def test_check_runs_on_every_event(self):
        # Pull requests and merge groups run check here, and no
        # Pipelines-as-Code run duplicates it.
        for name in ("check", "check-scripts", "check-lint"):
            # Skipped only on a nightly already proven (ScheduleGate).
            self.assertEqual(self.jobs[name]["if"],
                             "${{ !cancelled() && needs.select-lanes.outputs.skip != 'true' }}")
        self.assertFalse((ROOT / ".tekton/check.yaml").exists())
        for name in ("ci-gate", "pr-gate"):
            self.assertNotIn("CHECK_HERE", self.jobs[name]["steps"][0].get("env", {}))

    @unittest.skipUnless(__import__("shutil").which("jq"), "the gate expression runs under jq")
    def test_the_required_gate_verdict(self):
        # Both gates: each job alone can hold the merge or fail main.
        for gate in ("pr-gate", "ci-gate"):
            job = self.jobs[gate]
            expression = re.search(r"jq -e '([^']+)'", job["steps"][0]["run"]).group(1)

            def passes(**bad):
                results = {name: {"result": bad.get(name, "success"), "outputs": {}} for name in job["needs"]}
                return subprocess.run(["jq", "-e", expression], input=json.dumps(results), text=True,
                                      capture_output=True).returncode == 0
            self.assertTrue(passes(), gate)
            for name in ("select-lanes", "check", "check-scripts", "check-lint"):
                for result in ("failure", "cancelled", "skipped"):
                    self.assertFalse(passes(**{name: result}), f"{gate} passes with {name} {result}")

    @unittest.skipUnless(__import__("shutil").which("jq"), "the gate expression runs under jq")
    def test_the_required_gate_holds_a_red_ratchet(self):
        # Two pull requests can exceed a budget together (#2744), so a merge
        # group must run Ratchet. A pull request may leave it unselected.
        job = self.jobs["pr-gate"]
        expression = re.search(r"jq -e '([^']+)'", job["steps"][0]["run"]).group(1)
        for event in ("pull_request", "merge_group"):
            for result in ("success", "failure", "cancelled", "skipped"):
                results = {name: {"result": "success", "outputs": {}} for name in job["needs"]}
                results["ratchet"]["result"] = result
                passed = subprocess.run(["jq", "-e", expression], input=json.dumps(results), text=True,
                                        capture_output=True,
                                        env={**os.environ, "GITHUB_EVENT_NAME": event}).returncode == 0
                with self.subTest(event=event, result=result):
                    self.assertEqual(passed, result == "success" or (event, result) == ("pull_request", "skipped"))

    @unittest.skipUnless(__import__("shutil").which("jq"), "the gate expression runs under jq")
    def test_the_required_gate_holds_red_runa_tests(self):
        # #3746 merged with a failing Runa test, which only main ran. A merge
        # group whose change selects Runa may not skip them; others do.
        job = self.jobs["runa-tests"]
        self.assertIn("github.event_name == 'merge_group' && "
                      "contains(fromJSON(needs.select-lanes.outputs.workflows), 'runa')", job["if"])
        # The whole suite: no filter after the command.
        self.assertIn("cargo test --locked", [step.get("run") for step in job["steps"]])
        expression = re.search(r"jq -e '([^']+)'", self.jobs["pr-gate"]["steps"][0]["run"]).group(1)
        for event, workflows in (("pull_request", '["ratchet","runa"]'), ("merge_group", '["ratchet"]'),
                                 ("merge_group", '["ratchet","runa"]')):
            for result in ("success", "failure", "cancelled", "skipped"):
                results = {name: {"result": "success", "outputs": {}} for name in self.jobs["pr-gate"]["needs"]}
                results["select-lanes"]["outputs"]["workflows"] = workflows
                results["runa-tests"]["result"] = result
                passed = subprocess.run(["jq", "-e", expression], input=json.dumps(results), text=True,
                                        capture_output=True,
                                        env={**os.environ, "GITHUB_EVENT_NAME": event}).returncode == 0
                must = event == "merge_group" and "runa" in workflows
                with self.subTest(event=event, workflows=workflows, result=result):
                    self.assertEqual(passed, result == "success" or (result == "skipped" and not must))

    @unittest.skipUnless(__import__("shutil").which("jq"), "the gate expression runs under jq")
    def test_the_required_gate_holds_a_red_smoke_in_a_merge_group(self):
        # A pull request into main leaves the smoke to its merge group, so
        # the group must not merge without it when it is selected.
        expression = re.search(r"jq -e '([^']+)'", self.jobs["pr-gate"]["steps"][0]["run"]).group(1)
        for event, lanes in (("pull_request", '["gtk-shell-smoke"]'), ("merge_group", "[]"),
                             ("merge_group", '["gtk-shell-smoke"]')):
            for result in ("success", "failure", "cancelled", "skipped"):
                results = {name: {"result": "success", "outputs": {}} for name in self.jobs["pr-gate"]["needs"]}
                results["select-lanes"]["outputs"]["lanes"] = lanes
                results["gtk-shell-smoke"]["result"] = result
                passed = subprocess.run(["jq", "-e", expression], input=json.dumps(results), text=True,
                                        capture_output=True,
                                        env={**os.environ, "GITHUB_EVENT_NAME": event}).returncode == 0
                must = event == "merge_group" and "smoke" in lanes
                with self.subTest(event=event, lanes=lanes, result=result):
                    self.assertEqual(passed, event == "pull_request" or result == "success"
                                     or (result == "skipped" and not must))

    def test_only_a_pull_request_into_main_leaves_work_to_the_queue(self):
        # release/** branches have no merge queue: their pull requests keep
        # the smoke and every script test.
        here = "github.event_name != 'pull_request' || github.base_ref != 'main'"
        self.assertIn(f"&& ({here}) &&", self.jobs["gtk-shell-smoke"]["if"])
        step = next(step for step in self.jobs["check-scripts"]["steps"]
                    if step.get("name") == "Run the slow script tests side by side")
        self.assertEqual(step["env"]["QUEUE_TESTS"], "${{ " + here + " }}")
        left = step["run"].split('if [ "$QUEUE_TESTS" = true ]; then')[1]
        self.assertIn("scripts/tests/test_vm_app_integration.py", left)
        # The test that pins this workflow stays on every pull request.
        self.assertNotIn("ci-select-lanes-tests.py", left)

    def test_the_ledger_reads_runas_tests_wherever_it_runs(self):
        # Its runa:<name> references resolve against what runa-tests lists.
        ran = "contains(fromJSON(needs.select-lanes.outputs.lanes), 'parity-ledger')"
        self.assertIn(f"|| {ran}", self.jobs["runa-tests"]["if"])
        self.assertIn("runa-tests", self.jobs["parity-ledger"]["needs"])
        steps = self.jobs["runa-tests"]["steps"]
        runs = [str(step.get("run", "")) for step in steps]
        # Listed only after they passed, and without those that did not run.
        listing = next(index for index, run in enumerate(runs) if "--list --ignored" in run)
        self.assertGreater(listing, runs.index("cargo test --locked"))
        self.assertTrue(all("continue-on-error" not in step and "if" not in step for step in steps))
        upload = next(step["with"] for step in steps if "upload-artifact" in step.get("uses", ""))
        ledger = self.jobs["parity-ledger"]["steps"]
        path = next(step["with"]["path"] for step in ledger if step.get("with", {}).get("name") == upload["name"])
        command = next(step["run"] for step in ledger if "tuna-ledger check" in str(step.get("run", "")))
        self.assertIn(f"--runa-tests {path}/{Path(upload['path']).name} ", command)

    def test_runas_tests_restore_the_cache_that_runa_yml_saves(self):
        # The paths are part of a cache's identity, in their order.
        def cache(job, action):
            return next(step["with"] for step in job["steps"] if step.get("uses", "").startswith(f"actions/cache/{action}@"))
        runa = yaml.safe_load((ROOT / ".github/workflows/runa.yml").read_text())["jobs"]["runa"]
        ours = cache(self.jobs["runa-tests"], "restore")
        theirs = cache(runa, "restore")
        distro = "${{ steps.cache-platform.outputs.distro }}"
        self.assertEqual(self.jobs["runa-tests"]["runs-on"], runa["runs-on"])
        for key in ("path", "key", "restore-keys"):
            self.assertEqual(ours[key], theirs[key].replace(distro, runa["runs-on"]))


class ScheduleGate(unittest.TestCase):
    """The nightly skips a commit whose full battery already passed (#2105)."""

    def setUp(self):
        self.workflow = yaml.safe_load((ROOT / ".github/workflows/ci.yml").read_text())
        self.jobs = self.workflow["jobs"]

    def nightly(self, gate_skip, runs="", ledger="", fail="", event="schedule", full_run="*"):
        """Run select-lanes' nightly step with a stub gh; return its skip output.

        RUNS lists run ids, newest first; LEDGER is the passed parity-ledger
        job of FULL_RUN (default: of every run).
        """
        step = next(s for s in self.jobs["select-lanes"]["steps"] if s.get("id") == "nightly")
        with tempfile.TemporaryDirectory() as tmp:
            gh = Path(tmp, "gh")
            gh.write_text('#!/bin/sh\necho "$*" >> "$CALLS"\ncase "$*" in\n'
                          '*/runs/$FULL_RUN/jobs*) [ "$FAIL" = jobs ] && exit 1; printf "%s" "$JOB" ;;\n'
                          '*/jobs*) ;;\n'
                          # One page holds at most 100 runs.
                          '*--paginate*) [ "$FAIL" = runs ] && exit 1; printf "%s" "$RUNS" ;;\n'
                          '*) [ "$FAIL" = runs ] && exit 1; printf "%s" "$RUNS" | head -n 100 ;;\nesac\n')
            gh.chmod(0o755)
            output, calls = Path(tmp, "output"), Path(tmp, "calls")
            calls.touch()
            env = {"PATH": f"{tmp}:{os.environ['PATH']}", "GITHUB_OUTPUT": str(output),
                   "GITHUB_STEP_SUMMARY": str(Path(tmp, "summary")), "GITHUB_SHA": "a" * 40,
                   "REPO": "o/r", "GATE_SKIP": gate_skip, "CALLS": str(calls),
                   "GITHUB_EVENT_NAME": event,
                   # Not LEDGER: the step assigns that, and would export it here.
                   "RUNS": runs, "JOB": ledger, "FULL_RUN": full_run, "FAIL": fail}
            subprocess.run(["bash", "-eo", "pipefail", "-c", step["run"]], env=env, check=True,
                           capture_output=True, text=True)
            return output.read_text().strip(), calls.read_text()

    def test_the_shared_gate_runs_before_every_job(self):
        gate = self.jobs["gate"]
        self.assertEqual(gate["uses"], "tuna-os/ci/.github/workflows/reusable-schedule-gate.yml@main")
        self.assertEqual(gate["permissions"], {"actions": "read"})
        # Never conditional: ci-gate holds its result on every event.
        self.assertNotIn("if", gate)
        self.assertEqual(gate["with"]["runner"], self.jobs["select-lanes"]["runs-on"])
        select = self.jobs["select-lanes"]
        self.assertEqual(select["needs"], "gate")
        # A gate that broke must not skip the run (it fails open).
        self.assertEqual(select["if"], "${{ !cancelled() }}")
        self.assertEqual(select["outputs"]["skip"], "${{ steps.nightly.outputs.skip }}")
        for name in ("check", "check-scripts", "check-lint"):
            self.assertEqual(self.jobs[name]["needs"], "select-lanes", name)
            self.assertEqual(self.jobs[name]["if"],
                             "${{ !cancelled() && needs.select-lanes.outputs.skip != 'true' }}", name)

    def started(self, event, core_apps_only="", lanes=m.LANES, sound_gates_only="", core_apps="true", **forced):
        """The jobs GitHub starts when every lane and reusable workflow is
        selected and each started job succeeds, but for the results FORCED.

        A condition with no status function gets an implicit success(), which
        needs every ancestor to have succeeded, not only the direct needs.
        """
        forced = {name.replace("_", "-"): result for name, result in forced.items()}
        outputs = {"select-lanes": {"skip": "false", "core_apps": core_apps,
                                    "lanes": json.dumps(lanes),
                                    "workflows": json.dumps([n for n, j in self.jobs.items() if "uses" in j])},
                   "package-proofs": dict.fromkeys(PACKAGE_LANES, "success")}
        results, ancestors, started = {}, {}, set()

        def settle(name):
            if name in results:
                return
            job = self.jobs[name]
            needs = job.get("needs", [])
            needs = [needs] if isinstance(needs, str) else needs
            for need in needs:
                settle(need)
            ancestors[name] = set(needs).union(*(ancestors[need] for need in needs))
            good = all(results[need] == "success" for need in ancestors[name])
            contexts = {"github": {"event_name": event}, "inputs": {"core_apps_only": core_apps_only,
                                                                           "sound_gates_only": sound_gates_only},
                        "needs": {need: {"result": results[need], "outputs": outputs.get(need, {})}
                                  for need in needs}}
            runs = pac.condition(job.get("if"), pac.Evaluator(contexts, lambda: "success" if good else "failure"))
            if runs:
                started.add(name)
            results[name] = forced.get(name, "success") if runs else "skipped"
        for name in self.jobs:
            settle(name)
        return started

    def test_a_failed_gate_leaves_every_selected_job_running(self):
        # It fails open below select-lanes too: with only the implicit
        # success(), a red gate skipped the proof lanes while the required
        # pr-gate, which does not wait for them, let the pull request merge.
        for event in FastRequiredGate.EVENTS:
            expected = self.started(event)
            self.assertLessEqual({"journey", "gtk-shell", "marlin-vm", "arch-package", "parity-ledger"}, expected)
            self.assertEqual("ratchet" in expected, event in ("pull_request", "merge_group"))
            for result in ("failure", "cancelled", "skipped"):
                with self.subTest(event=event, gate=result):
                    self.assertEqual(expected - self.started(event, gate=result), set())

    def test_a_core_apps_only_dispatch_starts_only_the_core_consumer(self):
        # marlin-vm stays a selected lane, because the Core jobs key on it,
        # but its VM matrix and the reference context that reads the matrix's
        # artifacts must not run.
        lanes = ["arch-package", "marlin-vm"]
        core = {"gate", "select-lanes", "check", "check-scripts", "check-lint", "arch-package",
                "gdm51-native-package", "core-apps-image", "core-apps-leg", "native-core-apps", "ci-gate"}
        self.assertEqual(self.started("workflow_dispatch", core_apps_only=True, lanes=lanes), core)
        # Only the input removes them: the same lanes without it, and a full
        # dispatch, still run both.
        matrix = {"marlin-vm", "native-reference-context"}
        self.assertEqual(self.started("workflow_dispatch", core_apps_only=False, lanes=lanes),
                         core | matrix)
        for event in ("push", "schedule", "workflow_dispatch"):
            self.assertLessEqual(matrix, self.started(event, core_apps_only=False if event == "workflow_dispatch" else ""))

    def test_a_sound_gates_only_dispatch_starts_only_the_vm_leg(self):
        # The lifecycle leg alone: the reference context would find neither
        # of its artifacts, and nothing here proves the ledger's rows.
        lanes = ["arch-package", "marlin-vm"]
        sound = {"gate", "select-lanes", "check", "check-scripts", "check-lint", "arch-package",
                 "gdm51-native-package", "marlin-vm", "ci-gate"}
        self.assertEqual(self.started("workflow_dispatch", core_apps_only=False, sound_gates_only=True,
                                      lanes=lanes, core_apps="false"), sound)
        # Only the input removes the reference context.
        self.assertEqual(self.started("workflow_dispatch", core_apps_only=False, sound_gates_only=False,
                                      lanes=lanes, core_apps="false"), sound | {"native-reference-context"})

    def test_the_narrow_dispatch_inputs_reach_the_selector_through_env(self):
        # PyYAML reads the key `on` as the boolean True.
        inputs = self.workflow[True]["workflow_dispatch"]["inputs"]
        self.assertEqual(set(inputs), {"core_apps_only", "sound_gates_only"})
        for name in inputs:
            self.assertEqual((inputs[name]["type"], inputs[name]["default"]), ("boolean", False), name)
        step = next(s for s in self.jobs["select-lanes"]["steps"] if s.get("id") == "lanes")
        self.assertEqual(step["env"]["CORE_APPS_ONLY"], "${{ inputs.core_apps_only }}")
        self.assertEqual(step["env"]["SOUND_GATES_ONLY"], "${{ inputs.sound_gates_only }}")
        self.assertNotIn("${{", step["run"])

        def select(event, core, sound):
            with tempfile.TemporaryDirectory() as tmp:
                output = Path(tmp, "output")
                env = {"PATH": os.environ["PATH"], "GITHUB_OUTPUT": str(output), "GITHUB_EVENT_NAME": event,
                       "GITHUB_STEP_SUMMARY": str(Path(tmp, "summary")),
                       "CORE_APPS_ONLY": core, "SOUND_GATES_ONLY": sound}
                ran = subprocess.run(["bash", "-eo", "pipefail", "-c", step["run"]], env=env, cwd=ROOT,
                                     capture_output=True, text=True)
                lines = output.read_text().splitlines() if output.exists() else []
                return ran, {key: json.loads(value) for key, value in (line.split("=", 1) for line in lines)}
        narrow = ["arch-package", "marlin-vm"]
        full = [lane for lane in m.LANES if lane not in m.MERGE_QUEUE]
        for event, core, sound, lanes, core_apps in (
                ("workflow_dispatch", "true", "false", narrow, True),
                ("workflow_dispatch", "false", "true", narrow, False),
                ("workflow_dispatch", "false", "false", full, True),
                ("workflow_dispatch", "", "", full, True),
                ("schedule", "true", "", full, True), ("schedule", "", "true", full, True),
                ("schedule", "", "", full, True)):
            with self.subTest(event=event, core=core, sound=sound):
                ran, outputs = select(event, core, sound)
                self.assertEqual(ran.returncode, 0, ran.stderr)
                self.assertEqual((outputs["lanes"], outputs["core_apps"]), (lanes, core_apps))
        ran, outputs = select("workflow_dispatch", "true", "true")
        self.assertNotEqual(ran.returncode, 0)
        self.assertEqual(outputs, {})
        self.assertIn("core_apps_only and sound_gates_only cannot be combined", ran.stdout + ran.stderr)

    def test_a_failed_need_still_skips_its_consumers(self):
        # The explicit conditions replace success(): they must keep it for
        # each job's own needs.
        consumers = {
            "check": {"grid-cancel-comparison", "parity-ledger"},
            "runa": {"parity-ledger"},
            "runa-tests": {"parity-ledger"},
            "arch-package": {"package-proofs", "marlin-image", "marlin-vm", "core-apps-image", "core-apps-leg"},
            "gdm51-native-package": {"marlin-vm", "core-apps-image", "core-apps-leg"},
            "core-apps-image": {"core-apps-leg"},
            "journey-package": {"journey-shard"},
            "journey": {"docs-shots", "parity-ledger"},
            "desktop-proofs": {"docs-shots", "parity-ledger"},
            # All but check's jobs, the two gates and the jobs that join
            # others' results.
            "select-lanes": set(self.jobs) - {
                "gate", "select-lanes", "check", "check-scripts", "check-lint", "ci-gate", "pr-gate",
                "journey", "gtk-shell", "native-core-apps", "native-reference-context"},
        }
        for need, skipped in consumers.items():
            for event in ("pull_request", "push"):
                with self.subTest(need=need, event=event):
                    self.assertEqual(self.started(event, **{need: "failure"}) & skipped, set())

    def test_a_run_the_gate_does_not_skip_asks_nothing(self):
        # A nightly the gate lets run, and a gate that failed (no output).
        for value in ("false", ""):
            self.assertEqual(self.nightly(value, runs="1\n", ledger="2\n"), ("skip=false", ""))

    def test_only_a_schedule_honours_the_gate(self):
        # The gate is another repository's workflow at @main: a skip it
        # wrongly gives any other event must not reach the jobs.
        for event in ("push", "pull_request", "merge_group", "workflow_dispatch"):
            with self.subTest(event=event):
                self.assertEqual(self.nightly("true", runs="1\n", ledger="2\n", event=event), ("skip=false", ""))

    def test_only_a_passed_full_battery_skips_the_nightly(self):
        self.assertEqual(self.nightly("true", runs="1\n", ledger="2\n")[0], "skip=true")
        # A light push, or only a merge group: no full battery ran.
        self.assertEqual(self.nightly("true", runs="1\n")[0], "skip=false")
        self.assertEqual(self.nightly("true")[0], "skip=false")
        for fail in ("runs", "jobs"):
            self.assertEqual(self.nightly("true", runs="1\n", ledger="2\n", fail=fail)[0], "skip=false", fail)

    def test_a_full_battery_behind_pages_of_skipped_nightlies_still_skips(self):
        runs = "".join(f"{n}\n" for n in range(150, 0, -1))
        self.assertEqual(self.nightly("true", runs=runs, ledger="2\n", full_run="1")[0], "skip=true")

    def test_a_skipped_nightly_selects_no_lane(self):
        step = next(s for s in self.jobs["select-lanes"]["steps"] if s.get("id") == "lanes")
        self.assertEqual(step["env"]["NIGHTLY_SKIP"], "${{ steps.nightly.outputs.skip }}")
        self.assertIn('if [ "$DRAFT" = true ] || [ "$NIGHTLY_SKIP" = true ]; then', step["run"])

    @unittest.skipUnless(shutil.which("jq"), "the gate expression runs under jq")
    def test_ci_gate_accepts_skipped_checks_only_on_a_skipped_nightly(self):
        gate = self.jobs["ci-gate"]
        expression = re.search(r"jq -e '([^']+)'", gate["steps"][0]["run"]).group(1)

        def passes(skip, event="schedule", **results):
            needs = {name: {"result": "success", "outputs": {}} for name in gate["needs"]}
            needs["select-lanes"]["outputs"] = {"skip": skip, "core_apps": "false"}
            for name, result in results.items():
                needs[name.replace("_", "-")]["result"] = result
            return subprocess.run(["jq", "-e", expression], input=json.dumps(needs), text=True,
                                  env={**os.environ, "GITHUB_EVENT_NAME": event},
                                  capture_output=True).returncode == 0
        skipped = dict(check="skipped", check_scripts="skipped", check_lint="skipped")
        self.assertTrue(passes("true", **skipped))
        for event in ("push", "pull_request", "merge_group", "workflow_dispatch"):
            with self.subTest(event=event):
                self.assertFalse(passes("true", event, **skipped))
                self.assertTrue(passes("false", event))
        self.assertFalse(passes("false", **skipped))
        self.assertFalse(passes("true", check="failure"))
        self.assertFalse(passes("false", gate="failure"))

    def test_concurrency_never_cancels_main_or_scheduled_runs(self):
        concurrency = self.workflow["concurrency"]
        # Scheduled and dispatched runs each get their own group (#2140, #2174).
        self.assertEqual(concurrency["group"],
                         "${{ github.workflow }}-${{ github.ref }}"
                         "${{ (github.event_name == 'schedule' || github.event_name == 'workflow_dispatch')"
                         " && format('-{0}', github.run_id) || '' }}")
        # False on main, where every scheduled run is (#2105); a newer push
        # still supersedes a stale pull request run.
        self.assertEqual(concurrency["cancel-in-progress"], "${{ github.ref != 'refs/heads/main' }}")

    def test_no_two_workflows_share_a_cron_minute_and_hour(self):
        def values(field, size):
            found = set()
            for part in field.split(","):
                span, _, step = part.partition("/")
                low, _, high = span.partition("-")
                first = 0 if span == "*" else int(low)
                last = size - 1 if span == "*" or (step and not high) else int(high or low)
                found |= set(range(first, last + 1, int(step or 1)))
            return found
        owners = {}
        for path in sorted((ROOT / ".github/workflows").glob("*.yml")):
            workflow = yaml.safe_load(path.read_text())
            on = workflow.get("on", workflow.get(True))
            for entry in (on.get("schedule") or []) if isinstance(on, dict) else []:
                minute, hour = entry["cron"].split()[:2]
                for slot in {(h, n) for h in values(hour, 24) for n in values(minute, 60)}:
                    self.assertEqual(owners.setdefault(slot, path.name), path.name, slot)
        self.assertIn("ci.yml", owners.values())


class RustCaches(unittest.TestCase):
    """Rust caches are keyed per toolchain and target set, not per job (#2099)."""
    MAIN = "github.ref == 'refs/heads/main' && github.event_name != 'pull_request'"
    STABLE = "rust-stable-${{ steps.cache-platform.outputs.distro }}"

    def setUp(self):
        self.caches = {}
        for path in sorted((ROOT / ".github/workflows").glob("*.yml")):
            for name, job in yaml.safe_load(path.read_text())["jobs"].items():
                steps = job.get("steps", [])
                for step in steps:
                    if str(step.get("uses", "")).startswith("Swatinem/rust-cache@"):
                        self.caches[f"{path.stem}/{name}"] = (job, steps, step["with"])

    def test_every_cache_names_a_shared_key(self):
        self.assertIn("ci/check", self.caches)
        for name, (_, _, with_) in self.caches.items():
            self.assertIn("shared-key", with_, name)
            # rust-cache ignores `key` beside a shared key.
            self.assertNotIn("key", with_, name)

    def test_only_main_saves(self):
        allowed = {"false", "${{ %s }}" % self.MAIN, "${{ matrix.shard == 1 && %s }}" % self.MAIN,
                   "${{ matrix.target == 'control_frame' && %s }}" % self.MAIN}
        for name, (_, _, with_) in self.caches.items():
            self.assertIn(with_.get("save-if"), allowed, name)

    def test_the_debug_builds_share_one_key(self):
        sharing = {name for name, (_, _, with_) in self.caches.items() if with_["shared-key"] == self.STABLE}
        self.assertEqual(sharing, {"ci/check", "ci/drm-smoke", "ci/hotplug", "ci/orca-speech",
                                   "passkeys/passkeys", "runa/runa", "stress/churn", "stress/hotplug", "visual-capture/build"})

    def test_one_job_saves_each_entry(self):
        # Jobs sharing an entry build different crates, and the first to save
        # wins until Cargo.lock changes: a second saver could leave the others
        # rebuilding what it skipped on every run.
        savers, users = {}, {}
        for name, (job, _, with_) in self.caches.items():
            # ubuntu-latest is 26.04 (ci.yml's runner-24 comment).
            distros = set(re.findall(r"\d\d\.\d\d", job["runs-on"].replace("ubuntu-latest", "ubuntu-26.04")))
            self.assertEqual(len(distros), 1, name)
            entry = (with_["shared-key"], *distros)
            users.setdefault(entry, []).append(name)
            if with_["save-if"] != "false":
                savers.setdefault(entry, []).append(name)
                if "matrix" in job.get("strategy", {}):
                    self.assertIn("matrix.", with_["save-if"], f"every leg of {name} saves {entry}")
        for entry, names in users.items():
            self.assertEqual(len(savers.get(entry, [])), 1, f"{entry}: used by {names}, saved by {savers.get(entry)}")
        # drm-smoke builds every dependency the other 26.04 debug builds need,
        # but for a few of the greeter's in orca-speech.
        self.assertEqual(savers[(self.STABLE, "26.04")], ["ci/drm-smoke"])
        self.assertEqual(savers[(self.STABLE, "24.04")], ["ci/check"])

    def test_jobs_sharing_a_key_can_restore_each_others_entry(self):
        # The entry also depends on the cached paths, the toolchain and the
        # CARGO*/RUST* environment: a difference splits the key again.
        groups = {}
        for name, (job, _, with_) in self.caches.items():
            paths = {key: value for key, value in with_.items() if key not in ("shared-key", "save-if")}
            env = {key: value for key, value in job.get("env", {}).items()
                   if key.startswith(("CARGO", "CC", "CFLAGS", "CXX", "CMAKE", "RUST"))}
            # One rust-toolchain.toml for every job; RUSTUP_TOOLCHAIN, which
            # would override it, is part of env.
            groups.setdefault(with_["shared-key"], {})[name] = (paths, env)
        for key, jobs in groups.items():
            first = next(iter(jobs.values()))
            for name, inputs in jobs.items():
                self.assertEqual(inputs, first, f"{name} cannot share {key}")


if __name__ == "__main__":
    unittest.main()
