#!/usr/bin/env python3
"""ci-select-workflows picks the reusable workflows ci.yml calls."""
import importlib.machinery
import importlib.util
import json
import os
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parents[2]
_loader = importlib.machinery.SourceFileLoader("ci_select_workflows", str(ROOT / "scripts/ci-select-workflows"))
_spec = importlib.util.spec_from_loader(_loader.name, _loader)
m = importlib.util.module_from_spec(_spec)
_loader.exec_module(m)
sys.path.insert(0, str(ROOT / "scripts/lib"))
import parity_ledger  # noqa: E402


# Called in the merge group only; no ruleset requires them
# (docs/testing/ci-lanes.md, "Where coverage and visual-capture run").
QUEUED = {"coverage", "visual-capture", "runa"}


def load(name):
    return yaml.safe_load((ROOT / ".github/workflows" / name).read_text())


# The schedule gate, the only call of another repository's reusable workflow
# (jobs.<id>.uses): gh actions-lock does not lock those.
UNLOCKED = ("ci.yml", "gate", "tuna-os/ci/.github/workflows/reusable-schedule-gate.yml@main")


def lockable(name, workflow):
    """The OWNER/REPO@REF entries actions.lock must hold for workflow file NAME."""
    entries = set()
    for job_name, job in (workflow.get("jobs") or {}).items():
        refs = [step.get("uses") for step in job.get("steps") or []]
        if (name, job_name, job.get("uses")) != UNLOCKED:
            refs.append(job.get("uses"))
        for ref in refs:
            if not ref or ref.startswith(("./", "$/")):
                continue
            repo_path, tag = ref.split("@", 1)
            owner, repo = repo_path.split("/")[:2]
            entries.add(f"{owner.lower()}/{repo.lower()}@{tag}")
    return entries


def triggers(workflow):
    # PyYAML reads the key `on` as True.
    return workflow.get("on", workflow.get(True))


class Globs(unittest.TestCase):
    def test_star_stops_at_a_slash_and_double_star_does_not(self):
        self.assertTrue(m.matches("site/a/b.html", ["site/**"]))
        self.assertTrue(m.matches("Cargo.lock", ["Cargo.*"]))
        self.assertFalse(m.matches("scripts/lib/fixtures/gnome51-a/b", ["scripts/lib/fixtures/gnome51-*"]))
        self.assertTrue(m.matches("scripts/lib/fixtures/gnome51-a", ["scripts/lib/fixtures/gnome51-*"]))
        self.assertTrue(m.matches(".github/workflows/x.yml", ["**/.github/**"]))
        self.assertTrue(m.matches("vendor/a/.github/x.yml", ["**/.github/**"]))
        self.assertTrue(m.matches("action.yml", ["**/action.yml"]))
        self.assertFalse(m.matches("Cargo.toml.orig/x", ["Cargo.*"]))


class Selection(unittest.TestCase):
    def test_docs_run_only_the_every_pull_request_workflows(self):
        self.assertEqual(m.select(["README.md"]), ["ratchet"])

    def test_paths_pick_their_workflow(self):
        self.assertEqual(m.select(["crates/compositor/src/lib.rs"]), ["ratchet", "coverage", "runa"])
        self.assertEqual(m.select(["crates/shell-control-schema/src/lib.rs"]),
                         ["ratchet", "coverage", "fuzz", "runa"])
        self.assertEqual(m.select(["runa/src/main.rs"]), ["ratchet", "runa"])
        for tests in ("parity", "gpu"):
            self.assertEqual(m.select([f"scripts/lib/runa-{tests}-tests.py"]), ["ratchet", "runa"])
        self.assertEqual(m.select(["tests/gnome-reference/overview-transitions-reference.json"]),
                         ["ratchet", "runa"])
        self.assertEqual(m.select(["docs/visual-capture-matrix.md"]), ["ratchet", "visual-capture"])
        self.assertEqual(m.select(["site/index.html"]), ["ratchet", "site"])
        self.assertEqual(m.select(["scripts/tuna-vm-perf"]), ["ratchet", "perf-baseline", "corral-tools"])
        self.assertIn("bench", m.select(["scripts/lib/bench_parity.py"]))
        # The journey's QEMU backend (#1632) runs test_corral_qemu.py.
        for path in ("scripts/lib/corral_qemu.py", "scripts/lib/corral_qemu_disk.go",
                     "scripts/tests/test_corral_qemu.py", "scripts/lib/vm_firstboot_diagnosis.py",
                     ".github/workflows/session-restore-journey.yml"):
            with self.subTest(path=path):
                self.assertIn("corral-tools", m.select([path]))
        # The identity journey (#1547) runs test_corral_identity_journey.py.
        for path in ("scripts/tuna-corral-identity-journey", "scripts/lib/identity_guest.py"):
            with self.subTest(path=path):
                self.assertIn("corral-tools", m.select([path]))
        self.assertIn("fuzz", m.select([".github/workflows/fuzz.yml"]))
        self.assertIn("fuzz", m.select(["crates/ipp/src/lib.rs"]))

    def test_the_dictation_stand_in_runs_runa(self):
        # runa/dictation records and recognises with it (#4067).
        stand_in = "scripts/lib/tuna-dictation-hex"
        self.assertEqual(m.select([stand_in]), ["ratchet", "runa"])
        self.assertIn(stand_in, triggers(load("runa-gpu.yml"))["push"]["paths"])

    def test_a_rust_release_runs_the_workflows_that_build_with_it(self):
        self.assertEqual(m.select(["rust-toolchain.toml"]), ["ratchet", "coverage", "visual-capture", "stress", "runa", "passkeys"])

    def test_the_selector_edit_runs_every_workflow(self):
        self.assertEqual(m.select(["scripts/ci-select-workflows"]), list(m.WORKFLOWS))

    def test_cli_prints_a_github_output_line(self):
        out = subprocess.run([str(ROOT / "scripts/ci-select-workflows")], input="site/a.css\n",
                             capture_output=True, text=True, check=True).stdout
        self.assertEqual(out, 'workflows=["ratchet","site"]\n')


class WorkflowSync(unittest.TestCase):
    def setUp(self):
        self.jobs = load("ci.yml")["jobs"]
        self.callers = {name: job for name, job in self.jobs.items() if "uses" in job}
        # The schedule gate is tuna-os/ci's (ci-select-lanes-tests.py).
        del self.callers["gate"]

    def test_every_selected_workflow_has_one_caller_and_back(self):
        self.assertEqual(set(self.callers), set(m.WORKFLOWS))

    def test_callers_run_when_selected(self):
        for name, job in self.callers.items():
            selected = ("github.event_name == 'pull_request' && "
                        f"contains(fromJSON(needs.select-lanes.outputs.workflows), '{name}')")
            if name == "ratchet":
                # Every merge group counts too (#2744).
                selected = f"(github.event_name == 'merge_group' || {selected})"
            if name in QUEUED:
                # Once per queued pull request, not on every push (#3670).
                selected = selected.replace("'pull_request'", "'merge_group'")
            if name == "runa":
                # And for the ledger, which reads the S-RUNA-* results.
                selected = (f"(({selected}) || contains(fromJSON(needs.select-lanes.outputs.lanes), "
                            "'parity-ledger'))")
            with self.subTest(job=name):
                self.assertEqual(job["needs"], "select-lanes")
                # zizmor wants the self-repository syntax, as for ci-tool.
                self.assertTrue(job["uses"].startswith("$/.github/workflows/"), job["uses"])
                self.assertEqual(
                    job["if"],
                    # Not the implicit success(), which a failed schedule
                    # gate above select-lanes would fail (#2105).
                    "${{ !cancelled() && needs.select-lanes.result == 'success' && "
                    f"{selected} }}}}")
                self.assertIn(name, self.jobs["ci-gate"]["needs"])

    def test_select_lanes_outputs_the_selection(self):
        job = self.jobs["select-lanes"]
        self.assertEqual(job["outputs"]["workflows"], "${{ steps.workflows.outputs.workflows }}")
        step = next(step for step in job["steps"] if step.get("id") == "workflows")
        self.assertIn("scripts/ci-select-workflows", step["run"])
        self.assertIn("workflows=[]", step["run"])
        # A merge group has no pull request base: without its own, the
        # selection is empty there and the queued workflows never run.
        self.assertEqual(step["env"]["BASE_SHA"],
                         "${{ github.event.pull_request.base.sha || github.event.merge_group.base_sha }}")

    def test_no_required_gate_waits_for_the_queued_workflows(self):
        self.assertFalse(QUEUED & set(self.jobs["pr-gate"]["needs"]))

    def test_called_workflows_take_no_pull_request_trigger_of_their_own(self):
        for name, job in self.callers.items():
            path = job["uses"].removeprefix("$/.github/workflows/")
            with self.subTest(workflow=path):
                on = triggers(load(path))
                self.assertIn("workflow_call", on)
                self.assertNotIn("pull_request", on)
                self.assertNotIn("pull_request_target", on)

    def test_called_concurrency_groups_never_use_the_callers_name(self):
        # Called from ci.yml, github.workflow is "ci": a group built on it
        # collides with ci.yml's own group and the other called workflows.
        for name, job in self.callers.items():
            path = job["uses"].removeprefix("$/.github/workflows/")
            with self.subTest(workflow=path):
                group = str((load(path).get("concurrency") or {}).get("group", ""))
                self.assertNotIn("github.workflow", group)

    def test_called_jobs_stop_when_the_run_is_cancelled(self):
        # A job with if: always() still waits for a runner after its run is
        # cancelled, and ci.yml's next run in the group stays pending until
        # it finishes (#1258 was the same for ci-gate).
        for name, job in self.callers.items():
            path = job["uses"].removeprefix("$/.github/workflows/")
            for called_name, called in load(path)["jobs"].items():
                with self.subTest(workflow=path, job=called_name):
                    self.assertNotIn("always()", str(called.get("if", "")))

    def test_callers_grant_every_permission_their_jobs_declare(self):
        rank = {"none": 0, "read": 1, "write": 2}
        for name, job in self.callers.items():
            path = job["uses"].removeprefix("$/.github/workflows/")
            workflow = load(path)
            granted = job.get("permissions", {})
            declared = [workflow.get("permissions") or {}]
            declared += [called.get("permissions") or {} for called in workflow["jobs"].values()]
            for scopes in declared:
                for scope, level in scopes.items():
                    with self.subTest(job=name, scope=scope):
                        self.assertGreaterEqual(rank[granted.get(scope, "none")], rank[level])

    def test_no_other_workflow_triggers_on_pull_requests(self):
        # One workflow run, one gate: ci.yml.
        for path in sorted((ROOT / ".github/workflows").glob("*.yml")):
            # actions-security's checks are required by name (#2983).
            if path.name in ("ci.yml", "actions-security.yml"):
                continue
            if path.name == "gnome-orca-reference.yml":
                # The non-gating GNOME 51 Orca recorder re-records on pull
                # requests that touch the recorder (#352). Only that path
                # filter is allowed, and it asserts nothing.
                on = triggers(yaml.safe_load(path.read_text())) or {}
                self.assertEqual(set(on["pull_request"]), {"paths"})
                continue
            if path.name == "assist-net-pool.yml":
                # The pool measurement of the attended-help network proof
                # (#3114); AssistNetPool holds it to its own file.
                continue
            with self.subTest(workflow=path.name):
                on = triggers(yaml.safe_load(path.read_text())) or {}
                if isinstance(on, (str, list)):
                    on = {key: None for key in ([on] if isinstance(on, str) else on)}
                self.assertNotIn("pull_request", on)

    def test_lockfile_and_zizmor_report_on_every_pull_request_and_merge_group(self):
        # The organization ruleset requires checks named exactly `lockfile`
        # and `zizmor` (#2983): no filter, no caller prefix, no skip.
        workflow = load("actions-security.yml")
        on = triggers(workflow)
        for event in ("pull_request", "merge_group"):
            with self.subTest(event=event):
                self.assertIn(event, on)
                self.assertIsNone(on[event])
        self.assertNotIn("workflow_call", on)
        for name in ("lockfile", "zizmor"):
            with self.subTest(job=name):
                job = workflow["jobs"][name]
                self.assertFalse({"name", "if", "needs", "strategy"} & set(job))
        group = workflow["concurrency"]["group"]
        self.assertTrue(group.startswith("actions-security-"), group)

    def test_only_the_schedule_gate_call_needs_no_lock_entry(self):
        name, job, ref = UNLOCKED
        self.assertEqual(self.jobs[job]["uses"], ref)
        self.assertEqual(lockable(name, {"jobs": {job: {"uses": ref}}}), set())
        # Any other reusable workflow, job or file still needs its entry.
        other = "tuna-os/ci/.github/workflows/other.yml@main"
        for case in ((name, job, other), (name, "other", ref), ("fuzz.yml", job, ref)):
            with self.subTest(case=case):
                self.assertEqual(lockable(case[0], {"jobs": {case[1]: {"uses": case[2]}}}), {"tuna-os/ci@main"})

    def test_every_workflow_is_in_actions_lock(self):
        lock = load("actions.lock")
        locked_workflows = lock["workflows"]
        deps = lock["dependencies"]
        expected_keys = set()
        for path in sorted((ROOT / ".github/workflows").glob("*.yml")):
            workflow = yaml.safe_load(path.read_text()) or {}
            uses = lockable(path.name, workflow)
            if not uses:
                continue
            key = f".github/workflows/{path.name}"
            expected_keys.add(key)
            with self.subTest(workflow=path.name):
                self.assertIn(key, locked_workflows)
                entries = set(locked_workflows[key])
                self.assertTrue(uses.issubset(entries), f"missing from actions.lock: {sorted(uses - entries)}")
                for entry in entries:
                    self.assertIn(entry, deps)
        self.assertEqual(set(locked_workflows), expected_keys)


class AssistNetPool(unittest.TestCase):
    """assist-net-pool.yml measures the attended-help network proof on a
    karnataka pod without a label (#3114)."""

    STEP = "Verify attended-help pairing on an isolated network"

    def setUp(self):
        self.workflow = load("assist-net-pool.yml")
        self.job, = self.workflow["jobs"].values()

    def step(self, job):
        return next(step for step in job["steps"] if step.get("name") == self.STEP)

    def test_only_its_own_file_triggers_it_on_a_pull_request(self):
        on = triggers(self.workflow)
        self.assertEqual(set(on), {"pull_request", "workflow_dispatch"})
        self.assertEqual(on["pull_request"], {"paths": [".github/workflows/assist-net-pool.yml"]})

    def test_it_runs_on_the_pool_with_the_gtk_shell_safeguards(self):
        self.assertEqual(self.workflow["permissions"], {"contents": "read"})
        self.assertNotIn("permissions", self.job)
        self.assertNotIn("secrets.", (ROOT / ".github/workflows/assist-net-pool.yml").read_text())
        self.assertEqual(self.job["runs-on"], "tuna-ci-24.04")
        self.assertEqual(
            self.job["if"],
            "${{ (vars.CI_RUNNERS != 'hosted' || (github.event_name == 'workflow_dispatch' && "
            "inputs.ignore_hosted_switch)) && (github.event_name != 'pull_request' || "
            "github.event.pull_request.head.repo.full_name == github.repository) && "
            "(vars.CI_RUNNERS != 'opt-in' || github.event_name == 'workflow_dispatch' || "
            "contains(github.event.pull_request.labels.*.name, 'self-hosted')) }}")
        self.assertIn("timeout-minutes", self.job)

    def test_a_dispatch_ignores_the_hosted_switch_only_on_request(self):
        inputs = triggers(self.workflow)["workflow_dispatch"]["inputs"]
        self.assertEqual(set(inputs), {"ignore_hosted_switch"})
        self.assertEqual(inputs["ignore_hosted_switch"]["type"], "boolean")
        self.assertIs(inputs["ignore_hosted_switch"]["default"], False)

    def test_it_runs_the_proof_as_desktop_proofs_does(self):
        lane = self.step(load("ci.yml")["jobs"]["desktop-proofs"])
        # Without the ledger's assertion lines: this job feeds no ledger.
        commands = lane["run"].split("\n{\n")[0].strip()
        self.assertEqual(self.step(self.job)["run"].strip(), commands)
        self.assertEqual(self.step(self.job)["env"], lane["env"])


class PinnedRust(unittest.TestCase):
    """A change to rust-toolchain.toml runs every path-filtered workflow that
    builds with the pinned release (#2859), on its own pull request and push."""

    def test_every_path_filter_of_a_rust_build_lists_the_pin(self):
        callers = {job["uses"].removeprefix("$/.github/workflows/"): name
                   for name, job in load("ci.yml")["jobs"].items() if "uses" in job}
        checked = set()
        for path in sorted((ROOT / ".github/workflows").glob("*.yml")):
            text = path.read_text()
            # RUSTUP_TOOLCHAIN overrides the file (fuzz's dated nightly).
            if "RUSTUP_TOOLCHAIN:" in text or not re.search(r"\bcargo (?:build|test|clippy|llvm-cov)\b", text):
                continue
            filters = {}
            push = (triggers(yaml.safe_load(text)).get("push") or {})
            if "paths" in push:
                filters["push"] = push["paths"]
            if m.WORKFLOWS.get(callers.get(path.name)):
                filters["pull_request"] = m.WORKFLOWS[callers[path.name]]
            for event, patterns in filters.items():
                checked.add((path.name, event))
                with self.subTest(workflow=path.name, event=event):
                    self.assertTrue(m.matches("rust-toolchain.toml", patterns))
        self.assertIn(("measured-coverage.yml", "push"), checked)


class RunaSettings(unittest.TestCase):
    """runa/parity ignores a failed `gsettings set`, and each shell then falls
    back to its own dash. runa.yml must install and check what it sets."""

    def setUp(self):
        self.steps = load("runa.yml")["jobs"]["runa"]["steps"]

    def check(self, missing):
        """The settings step's result where `gsettings` does not know MISSING."""
        step = next(step for step in self.steps if step.get("id") == "settings")
        with tempfile.TemporaryDirectory() as directory:
            stub = Path(directory) / "gsettings"
            stub.write_text('#!/bin/sh\ncase "$2 $3" in "$MISSING"*) exit 1;; esac\n')
            stub.chmod(0o755)
            env = dict(os.environ, PATH=f"{directory}:{os.environ['PATH']}", MISSING=missing)
            return subprocess.run(["bash", "-e", "-c", step["run"]], env=env, capture_output=True, text=True)

    def test_the_package_with_gnome_shells_schema_is_installed(self):
        install = next(step["run"] for step in self.steps if "ci-apt-get install" in step.get("run", ""))
        self.assertIn("gnome-shell-common", install.split())

    def test_a_missing_schema_or_key_fails_by_name(self):
        self.assertEqual(self.check("none").returncode, 0)
        for missing in ("org.gnome.shell ", "org.gnome.shell favorite-apps",
                        "org.gnome.desktop.search-providers disable-external"):
            with self.subTest(missing=missing):
                result = self.check(missing)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(f"::error::{missing}", result.stdout)

    def test_the_comparison_waits_for_the_settings_check(self):
        ids = [step.get("id") for step in self.steps]
        self.assertIn("settings", ids)
        self.assertLess(ids.index("settings"), ids.index("parity"))
        self.assertIn("steps.settings.outcome == 'success'", self.steps[ids.index("parity")]["if"])


class RunaSession(unittest.TestCase):
    """The session job's log shows only its tail: each check keeps its output, and its status."""

    def setUp(self):
        self.steps = load("runa-gpu.yml")["jobs"]["session"]["steps"]

    def test_each_check_keeps_its_output_and_fails_as_before(self):
        checks = [step["run"] for step in self.steps if "runa/" in step.get("run", "")]
        self.assertGreaterEqual(len(checks), 40)
        for run in checks:
            for status, verdict in ((3, "fail"), (0, "pass")):
                with self.subTest(run=run, status=status), tempfile.TemporaryDirectory() as tmp:
                    # The check itself is stood in for.
                    stubbed, count = re.subn(r"runa/checked (session-report) ([a-z-]+) (?:\S+python3 )?runa/\2 .*$",
                                             rf"{ROOT}/runa/checked \1 \2 sh -c 'echo it >&2; exit {status}'",
                                             run.strip(), flags=re.M)
                    self.assertEqual(count, 1)
                    done = subprocess.run(["bash", "-e", "-c", stubbed], cwd=tmp,
                                          capture_output=True, text=True, timeout=30)
                    self.assertEqual((done.returncode, done.stdout), (status, "it\n"))
                    log, = Path(tmp, "session-report").glob("*.log")
                    self.assertEqual(Path(tmp, "session-report/assertions.txt").read_text(),
                                     f"S-RUNA-{log.stem.upper()} {verdict} runa/{log.stem}\n")

    def test_a_check_that_left_a_part_out_is_no_proof(self):
        with tempfile.TemporaryDirectory() as tmp:
            done = subprocess.run([ROOT / "runa/checked", tmp, "aids", "echo", "skipped: IBus isn't here"],
                                  capture_output=True, text=True, timeout=30)
            self.assertEqual(done.returncode, 0)
            self.assertEqual(Path(tmp, "assertions.txt").read_text(), "S-RUNA-AIDS fail runa/aids\n")

    def test_every_session_check_the_ledger_cites_runs_and_is_read(self):
        jobs = load("runa-gpu.yml")["jobs"]
        recorded = {"S-RUNA-" + name.upper() for job in ("session", "speech") for step in jobs[job]["steps"]
                    for name in re.findall(r"runa/checked \S+-report ([a-z-]+) ", step.get("run", ""))}
        rows, errors = parity_ledger.load(ROOT / "docs/parity")
        self.assertEqual(errors, [])
        cited = {ref.removeprefix("proof:") for row in rows for ref in row["tests"] if ref.startswith("proof:S-RUNA-")}
        self.assertTrue(cited)
        self.assertEqual(cited - recorded, set())
        ledger = load("ci.yml")["jobs"]["parity-ledger"]
        self.assertIn("runa", ledger["needs"])
        self.assertIn("needs.runa.result == 'success'", ledger["if"])
        paths = {step["with"]["name"]: step["with"]["path"] for step in ledger["steps"]
                 if "name" in step.get("with", {})}
        command = next(step["run"] for step in ledger["steps"] if "tuna-ledger check" in step.get("run", ""))
        for job, name in (("session", "runa-session-report"), ("speech", "runa-speech-report")):
            self.assertIn(name, [step.get("with", {}).get("name") for step in jobs[job]["steps"]])
            self.assertIn(f"--assertions {paths[name]}/assertions.txt ", command)

    def test_a_dispatched_full_run_checks_runa_and_leaves_the_gpu_alone(self):
        # A called workflow sees its caller's event: ci.yml's dispatch is not this file's own.
        workflow = load("runa-gpu.yml")
        self.assertIs(triggers(workflow)["workflow_call"]["inputs"]["called"]["default"], True)
        # card follows main's ref-based gating as well as called: a dispatch
        # from main runs the GPU job, a dispatch from a branch runs card.
        expected = {
            "card": "github.event_name != 'workflow_dispatch' || github.ref != 'refs/heads/main' || inputs.called",
            "session": "github.event_name != 'workflow_dispatch' || inputs.called",
            "speech": "github.event_name != 'workflow_dispatch' || inputs.called",
            "gpu": "github.event_name == 'workflow_dispatch' && github.ref == 'refs/heads/main' && !inputs.called",
        }
        for name, job in workflow["jobs"].items():
            if name != "build":
                self.assertEqual(job["if"], expected[name], name)

    def test_what_the_checks_read_the_tree_with_is_installed(self):
        installed = next(step["run"].split() for step in self.steps
                         if "ci-apt-get install" in step.get("run", ""))
        root = Path(__file__).resolve().parents[2]
        for script in re.findall(r"runa/[a-z-]+", " ".join(s.get("run", "") for s in self.steps)):
            if "tuna-a11y-dump.py" in (root / script).read_text():
                self.assertIn("python3-pyatspi", installed, f"{script} imports pyatspi")

    def test_the_output_is_uploaded(self):
        upload = self.steps[-1]
        self.assertEqual(upload["with"]["name"], "runa-session-report")
        self.assertEqual(upload["with"]["path"], "session-report")
        self.assertEqual(upload["if"], "always()")


class RunaSpeech(unittest.TestCase):
    """runa/speech is the proof that Orca reads Runa (#2562), with the GTK shell's Orca."""

    def setUp(self):
        self.job = load("runa-gpu.yml")["jobs"].get("speech", {})
        self.steps = self.job.get("steps", [])

    def test_the_speech_job_runs_the_check(self):
        runs = [step.get("run", "") for step in self.steps]
        self.assertIn("runa/checked speech-report speech runa/speech bin bin/runa-tuna speech-report", runs)
        self.assertEqual(self.job["needs"], "build")
        self.assertNotIn("continue-on-error", str(self.job))

    def test_it_installs_the_gtk_shells_orca(self):
        def install(steps):
            return next((step["run"] for step in steps
                         if step.get("name") == "Build and install pinned native Orca"), None)

        gtk = install(load("ci.yml")["jobs"]["orca-speech"]["steps"])
        self.assertEqual(install(self.steps), gtk.replace("orca-speech-artifacts", "speech-report"))

    def test_an_editable_toggle_opens_its_menu_by_keyboard(self):
        """Quick settings are edited in place: a toggle's menu opens with the Menu key and Escape leaves it."""
        script = (ROOT / "runa/speech").read_text()
        steps = re.search(r"^tab_to edit-tile .*?^step edit-close Escape", script, re.M | re.S)
        self.assertIsNotNone(steps)
        self.assertIn("step edit-menu-open Menu", steps.group(0))
        self.assertNotIn("Edit Quick Settings", script)

    def test_the_reply_banner_keeps_its_buttons_on_ubuntu(self):
        """Ubuntu's AppArmor profile for notify-send denies GetCapabilities: it drops every -A."""
        script = (ROOT / "runa/speech").read_text()
        send = re.search(r"^step reply\n(.*?)^said ", script, re.M | re.S).group(1)
        with tempfile.TemporaryDirectory() as tmp:
            for tool in ("gdbus", "notify-send"):
                stub = Path(tmp) / tool
                stub.write_text(f'#!/bin/sh\nprintf "%s\\n" {tool} "$@" >>"{tmp}/sent"\n')
                stub.chmod(0o755)
            subprocess.run(["sh", "-euc", 'PIDS=\n' + send + 'wait'], check=True, timeout=30,
                           env={**os.environ, "PATH": f"{tmp}:{os.environ['PATH']}",
                                "OUT": tmp, "SOCKET": "none"})
            sent = (Path(tmp) / "sent").read_text().splitlines()
        self.assertEqual(sent[0], "gdbus")
        self.assertIn("org.freedesktop.Notifications.Notify", sent)
        self.assertIn("['inline-reply', 'Answer', 'open', 'Open']", sent)
        # gdbus takes a value that starts with "-" for an option of its own.
        values = sent[sent.index("org.freedesktop.Notifications.Notify") + 1:]
        self.assertEqual([value for value in values if value.startswith("-")], [])

    def test_a_line_never_reached_reports_what_was_said_on_the_way(self):
        script = (Path(__file__).resolve().parents[2] / "runa/speech").read_text()
        go_to = re.search(r"^go_to\(\) \{\n.*?^\}$", script, re.M | re.S).group(0)
        with tempfile.TemporaryDirectory() as tmp:
            stubs = (
                'sleep() { :; }\n'
                'step() { echo "=== $1" >>"$SPOKEN"; [ $# = 1 ] || echo "Open button" >>"$SPOKEN"; }\n'
            )
            done = subprocess.run(
                ["sh", "-euc", stubs + go_to + '\ngo_to reply-button Answer Tab'],
                env={**os.environ, "SPOKEN": f"{tmp}/spoken.log", "PY": "python3",
                     "LIB": str(ROOT / "scripts/lib/tuna-orca-speech.py")},
                capture_output=True, text=True, check=True)
        self.assertIn('never reached "Answer"', done.stderr)
        self.assertEqual(done.stderr.count("Open button"), 15)


class PatchedGtk(unittest.TestCase):
    """orca-speech runs on the GTK 4 whose AT-SPI Contains is fixed (#3898)."""
    VERSION = "4.22.4+ds-0ubuntu0.2+tuna1"

    def setUp(self):
        self.job = load("ci.yml")["jobs"]["orca-speech"]
        self.names = [step.get("name", step.get("run", step.get("uses"))) for step in self.job["steps"]]
        self.steps = dict(zip(self.names, self.job["steps"]))

    def step(self, name):
        self.assertIn(name, self.steps)
        return self.steps[name]

    def test_a_cold_build_is_saved_before_the_proofs(self):
        build = self.step("Build the pinned patched GTK 4")
        restore, save = self.step("Restore the patched GTK 4"), self.step("Save the patched GTK 4")
        commit = re.search(r"factory_commit=([0-9a-f]{40})\n", build["run"]).group(1)
        self.assertIn(commit, restore["with"]["key"])
        for key in ("key", "path"):
            self.assertEqual(restore["with"][key], save["with"][key])
        self.assertEqual(build["if"], "steps.patched-gtk.outputs.cache-hit != 'true'")
        self.assertIn(build["if"], save["if"])
        order = [self.names.index(name) for name in (
            "Restore the patched GTK 4", "Build the pinned patched GTK 4", "Save the patched GTK 4",
            "Install the patched GTK 4", "scripts/tuna-orca-speech-proof --artifacts orca-speech-artifacts")]
        self.assertEqual(order, sorted(order))
        # A cold build took 52 minutes in the factory, the rest of the job 16.
        self.assertGreaterEqual(build["timeout-minutes"], 75)
        self.assertGreaterEqual(self.job["timeout-minutes"], build["timeout-minutes"] + 30)

    def install(self, version=VERSION, after=VERSION, damaged=False):
        """Run the install step on stub debs; dpkg-query reports AFTER once apt ran."""
        run = self.step("Install the patched GTK 4")["run"]
        with tempfile.TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            debs, tools = tmp / "patched-gtk4", tmp / "bin"
            debs.mkdir()
            tools.mkdir()
            for package in ("libgtk-4-1", "libgtk-4-dev", "gtk-4-tests"):
                (debs / f"{package}_1_amd64.deb").write_text(package)
            (debs / "factory.txt").write_text("factory_commit=abc\n")
            subprocess.run("sha256sum -- *.deb >SHA256SUMS", shell=True, cwd=debs, check=True)
            if damaged:
                (debs / "libgtk-4-1_1_amd64.deb").write_text("other")
            # libgtk-4-1 and libgtk-4-dev are installed, gtk-4-tests is not.
            for name, body in {
                "dpkg-deb": f'case "$3" in Package) cat "$2" ;; Version) echo "{version}" ;; esac',
                "dpkg-query": 'for last; do :; done; [ "$last" != gtk-4-tests ] || exit 1\n'
                              'case "$2" in *Status*) echo "install ok installed" ;; '
                              f'*) [ -e "{tmp}/apt" ] && echo "{after}" || echo stock ;; esac',
                "sudo": f'printf "%s\\n" "$@" >"{tmp}/apt"',
            }.items():
                (tools / name).write_text(f"#!/bin/sh\n{body}\n")
                (tools / name).chmod(0o755)
            done = subprocess.run(["bash", "-c", run], capture_output=True, text=True, timeout=30, env={
                **os.environ, "PATH": f"{tools}:{os.environ['PATH']}",
                "RUNNER_TEMP": str(tmp), "GITHUB_WORKSPACE": str(tmp)})
            apt = (tmp / "apt").read_text() if (tmp / "apt").exists() else ""
            receipt = tmp / "orca-speech-artifacts/native-gtk4-package.txt"
            return done, apt, receipt.read_text() if receipt.exists() else ""

    def test_the_install_replaces_the_installed_binaries_and_logs_the_version(self):
        done, apt, receipt = self.install()
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertIn("/libgtk-4-1_1_amd64.deb", apt)
        self.assertIn("/libgtk-4-dev_1_amd64.deb", apt)
        self.assertNotIn("gtk-4-tests", apt)
        for text in (done.stdout, receipt):
            self.assertIn(f"libgtk-4-1 {self.VERSION}", text)
        self.assertIn("factory_commit=abc", receipt)

    def test_the_install_fails_on_another_version_or_a_damaged_cache(self):
        for case, tried in (({"version": "4.22.4+ds-0ubuntu0.2"}, False), ({"damaged": True}, False),
                            ({"after": "4.22.4+ds-0ubuntu0.2"}, True)):
            with self.subTest(case):
                done, apt, _ = self.install(**case)
                self.assertNotEqual(done.returncode, 0)
                self.assertEqual(bool(apt), tried)


class RunaScale2(unittest.TestCase):
    """The scale 2 comparison fails over a limit, and prove_limits zeroes the
    limits of both scales (#3065)."""

    def setUp(self):
        self.steps = {step["id"]: step for step in load("runa.yml")["jobs"]["runa"]["steps"] if "id" in step}

    def test_the_scale_2_comparison_is_held_to_limits(self):
        step = self.steps["parity-2x"]
        self.assertIn("--check", step["run"].split())
        self.assertIn("steps.limits.outcome != 'failure'", step["if"])

    def test_prove_limits_zeroes_both_limits_files(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "runa").mkdir()
            files = [root / "runa/parity.tsv", root / "runa/parity-2x.tsv"]
            for path in files:
                path.write_text("# element\tlimit\nmonth\t4.0\n")
            subprocess.run(["git", "init", "-q"], cwd=root, check=True)
            env = dict(os.environ, RUNNER_TEMP=directory)
            subprocess.run(["bash", "-e", "-c", self.steps["limits"]["run"]], cwd=root, env=env,
                           check=True, capture_output=True)
            for path in files:
                with self.subTest(file=path.name):
                    self.assertEqual(path.read_text(), "# element\tlimit\nmonth\t0\n")


class WorkflowSize(unittest.TestCase):
    """scripts/check-workflow-size stops a workflow file GitHub would not run."""
    TOOL = ROOT / "scripts/check-workflow-size"

    def run_on(self, *args):
        return subprocess.run([self.TOOL, *args], capture_output=True, text=True)

    def test_the_workflows_are_below_the_limit(self):
        result = self.run_on()
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_a_file_over_the_limit_fails_by_name(self):
        limit = int(re.search(r"^LIMIT = ([\d_]+)$", self.TOOL.read_text(), re.M)[1])
        # GitHub started a file of 510444 bytes and not one of 512285.
        self.assertLess(limit, 500_000)
        with tempfile.TemporaryDirectory() as directory:
            Path(directory, "fits.yml").write_text("#" * limit)
            Path(directory, "actions.lock").write_text("#" * (limit + 1))
            self.assertEqual(self.run_on(directory).returncode, 0)
            Path(directory, "big.yml").write_text("#" * (limit + 1))
            result = self.run_on(directory)
            self.assertEqual(result.returncode, 1)
            self.assertIn(f"::error::big.yml is {limit + 1} bytes", result.stdout)
            self.assertNotIn("fits.yml", result.stdout)

    def test_a_required_check_outside_ci_runs_it(self):
        steps = load("actions-security.yml")["jobs"]["zizmor"]["steps"]
        self.assertIn("scripts/check-workflow-size", [step.get("run") for step in steps])


class RunaScriptInputs(unittest.TestCase):
    """The repository files a runa/ script reads through its $root."""

    def inputs(self):
        for script in sorted((ROOT / "runa").iterdir()):
            if script.is_file() and not script.suffix:
                for path in re.findall(r'\$root/([\w.-]+(?:/[\w.-]+)+)', script.read_text()):
                    if not path.startswith(("target/", "runa/target/", "runa/.deps/")):
                        yield script.name, path

    def test_they_exist(self):
        missing = [(s, p) for s, p in self.inputs() if not (ROOT / p).exists()]
        self.assertEqual(missing, [])

    def test_the_microphones_voice_selects_the_workflow_that_plays_it(self):
        voices = [p for s, p in self.inputs() if s == "microphones" and p.endswith(".wav")]
        self.assertEqual(len(voices), 1)
        self.assertTrue(m.matches(voices[0], m.WORKFLOWS["runa"]), voices)

    def test_what_dictation_reads_selects_the_workflow_that_runs_it(self):
        read = {p for s, p in self.inputs() if s == "dictation"}
        files = ["scripts/lib/tuna-dictation-hex", "share/ibus/component/tuna-dictation.xml"]
        self.assertLessEqual(set(files), read)
        # The session compiles the schema; runa/dictation turns its key on.
        files.append("share/glib-2.0/schemas/org.tuna.dictation.gschema.xml")
        pushed = load("runa-gpu.yml")[True]["push"]["paths"]
        for path in files:
            with self.subTest(path=path):
                self.assertTrue((ROOT / path).is_file())
                self.assertIn("runa", m.select([path]))
                self.assertTrue(m.matches(path, pushed))


if __name__ == "__main__":
    unittest.main()
