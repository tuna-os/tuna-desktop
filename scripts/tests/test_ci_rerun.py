#!/usr/bin/env python3
"""Offline tests for the classify-then-rerun-once sweep (no API calls)."""
import contextlib
import copy
import datetime
import importlib.machinery
import importlib.util
import io
import json
import os
from pathlib import Path
import re
import sys
import tempfile
import unittest
from unittest import mock
import urllib.error
from urllib.parse import parse_qs, urlsplit

SCRIPTS = Path(__file__).resolve().parents[1]
ROOT = SCRIPTS.parent
sys.path.insert(0, str(SCRIPTS))
loader = importlib.machinery.SourceFileLoader("tuna_ci_rerun", str(SCRIPTS / "tuna-ci-rerun"))
spec = importlib.util.spec_from_loader(loader.name, loader)
rerun = importlib.util.module_from_spec(spec)
loader.exec_module(rerun)

REPO = "tuna-os/tuna-desktop"
NOW = datetime.datetime(2026, 12, 22, 12, 0, tzinfo=datetime.timezone.utc)
SHA = "a" * 40
FLAKY = {"ci-gate", "colour-native", "journey", "gtk-shell-shard (3)"}


def job(name, conclusion="success", step=None):
    """A job whose `step` (default: its own test) carries its conclusion."""
    steps = [{"number": 1, "name": "Set up job", "conclusion": "success"},
             {"number": 2, "name": "Run actions/checkout@v7.0.1", "conclusion": "success"},
             {"number": 3, "name": "Run the proof", "conclusion": "success"},
             {"number": 9, "name": "Complete job", "conclusion": "success"}]
    if step is not None and step not in [item["name"] for item in steps]:
        steps[2]["name"] = step
    for item in steps:
        if conclusion != "success" and item["name"] == (step or "Run the proof"):
            item["conclusion"] = conclusion
    return {"name": name, "status": "completed", "conclusion": conclusion, "steps": steps}


GATE = job("proof-lanes", "failure")


def run(run_id=1, **fields):
    result = {"id": run_id, "event": "pull_request", "status": "completed", "conclusion": "failure",
              "run_attempt": 1, "head_sha": SHA, "head_branch": "topic&page=9#x",
              "updated_at": "2026-12-22T11:30:00Z", "head_repository": {"full_name": REPO},
              "pull_requests": [{"number": 42}]}
    result.update(fields)
    return result


class API:
    def __init__(self, runs, jobs, head=SHA, state="open"):
        self.runs = {item["id"]: copy.deepcopy(item) for item in runs}
        self.jobs = jobs
        self.pull = {"number": 42, "state": state,
                     "head": {"sha": head, "ref": "topic&page=9#x", "repo": {"full_name": REPO}}}
        self.posted = []
        self.before_reread = lambda: None
        self.reads = 0
        self.before_read = lambda number: None

    def get(self, path):
        self.reads += 1
        self.before_read(self.reads)
        url = urlsplit(path)
        query = {key: value[0] for key, value in parse_qs(url.query).items()}
        if url.path == "actions/workflows/ci.yml/runs":
            found = [item for item in self.runs.values()
                     if query.get("status") in (None, item["conclusion"])
                     and query.get("head_sha") in (None, item["head_sha"])
                     and query.get("branch") in (None, item["head_branch"])]
            return self.page("workflow_runs", found, query)
        if found := re.fullmatch(r"actions/runs/(\d+)/attempts/1/jobs", url.path):
            return self.page("jobs", self.jobs[int(found[1])], query)
        if found := re.fullmatch(r"actions/runs/(\d+)", url.path):
            self.before_reread()
            return copy.deepcopy(self.runs[int(found[1])])
        if url.path == "pulls/42":
            return copy.deepcopy(self.pull)
        raise AssertionError(f"unexpected read {path}")

    @staticmethod
    def page(key, items, query):
        size, number = int(query["per_page"]), int(query["page"])
        return {"total_count": len(items), key: copy.deepcopy(items[(number - 1) * size:number * size])}

    def post(self, run_id):
        self.posted.append(run_id)
        self.runs[run_id].update(run_attempt=self.runs[run_id]["run_attempt"] + 1)

    def sweep(self, apply=True):
        rerun.sweep(self.get, self.post, FLAKY, NOW, REPO, apply)
        return self.posted


def one(*jobs, **fields):
    return API([run(**fields)], {1: list(jobs)})


class RerunOnce(unittest.TestCase):
    def test_quarantined_flake_is_rerun_once(self):
        api = one(job("check"), job("colour-native", "failure"), GATE)
        self.assertEqual(api.sweep(), [1])
        # The rerun failed again: the same run is now on attempt 2.
        self.assertEqual(api.sweep(), [1])

    def test_deterministic_red_is_not_rerun(self):
        self.assertEqual(one(job("check", "failure"), GATE).sweep(), [])

    def test_job_already_rerun_is_not_rerun_again(self):
        self.assertEqual(one(job("colour-native", "failure"), GATE, run_attempt=2).sweep(), [])

    def test_a_deterministic_red_beside_a_flake_is_not_rerun(self):
        self.assertEqual(one(job("colour-native", "failure"), job("check", "failure"), GATE).sweep(), [])

    def test_infra_failure_is_rerun(self):
        lost = job("check", "failure")
        lost["steps"][2]["conclusion"] = None  # the runner died mid-step
        for failed in (lost, job("check", "failure", "Set up job"),
                       job("check", "failure", "Run actions/checkout@v7.0.1"),
                       job("check", "cancelled", "Run actions/checkout@v7.0.1")):
            self.assertEqual(one(failed, GATE).sweep(), [1])

    def test_a_job_timeout_in_its_own_step_is_not_rerun(self):
        self.assertEqual(one(job("check", "cancelled"), GATE).sweep(), [])

    def test_only_a_failure_without_a_failed_step_is_a_lost_runner(self):
        passed = job("check")["steps"]
        for conclusion, posted in (("timed_out", []), ("cancelled", []), ("failure", [1])):
            for steps in ([], passed):
                with self.subTest(conclusion=conclusion, steps=len(steps)):
                    ended = dict(job("check", conclusion), steps=steps)
                    self.assertEqual(one(ended, GATE).sweep(), posted)

    def test_a_quarantined_job_that_timed_out_is_rerun_once(self):
        api = one(dict(job("colour-native", "timed_out"), steps=[]), GATE)
        self.assertEqual(api.sweep(), [1])
        self.assertEqual(api.sweep(), [1])
        self.assertEqual(one(dict(job("colour-native", "cancelled"), steps=[]), GATE).sweep(), [])

    def test_a_second_red_run_of_the_same_commit_is_not_rerun(self):
        for other in ({}, {"conclusion": "success", "run_attempt": 2}):
            api = API([run(1, **other), run(2)], {1: [job("colour-native", "failure"), GATE],
                                                  2: [job("colour-native", "failure"), GATE]})
            self.assertEqual(api.sweep(), [])

    def test_dry_run_posts_nothing(self):
        self.assertEqual(one(job("colour-native", "failure"), GATE).sweep(apply=False), [])

    def test_state_is_read_again_before_the_rerun(self):
        api = one(job("colour-native", "failure"), GATE)
        api.before_reread = lambda: api.runs[1].update(run_attempt=2)
        self.assertEqual(api.sweep(), [])


class Aggregates(unittest.TestCase):
    def test_a_quarantined_gate_never_excuses_the_job_it_reports(self):
        self.assertEqual(one(job("check", "failure"), job("ci-gate", "failure")).sweep(), [])

    def test_a_gate_that_failed_alone_is_its_own_flake(self):
        self.assertEqual(one(job("check"), job("ci-gate", "failure")).sweep(), [1])
        self.assertEqual(one(job("check"), GATE).sweep(), [])

    def test_a_shard_flake_fails_its_join_and_cancels_its_siblings(self):
        shard, sibling = job("gtk-shell-shard (3)", "failure"), job("gtk-shell-shard (1)", "cancelled")
        join = job("gtk-shell", "failure", "Require every gtk-shell shard to have passed")
        self.assertEqual(one(shard, sibling, join, GATE).sweep(), [1])
        # The join's own proof failed: that is not the shard's flake.
        self.assertEqual(one(shard, sibling, job("gtk-shell", "failure"), GATE).sweep(), [])
        # Another shard is not quarantined.
        self.assertEqual(one(job("gtk-shell-shard (2)", "failure"), join, GATE).sweep(), [])

    def test_quarantined_journey_does_not_excuse_its_shards(self):
        join = job("journey", "failure", "Require every gate of a full unsharded run")
        self.assertEqual(one(job("journey-shard (2)", "failure"), join, GATE).sweep(), [])
        self.assertEqual(one(job("journey-shard (2)"), join, GATE).sweep(), [1])


class GateNames(unittest.TestCase):
    def test_every_name_a_gate_takes_in_ci_is_known(self):
        # The names come from ci.yml, so a gate cannot take a new one unseen.
        workflow = (ROOT / ".github/workflows/ci.yml").read_text().split("\njobs:\n", 1)[1]
        names = set()
        for block in re.split(r"^(?=  [\w-]+:$)", workflow, flags=re.M):
            found = re.match(r"  ([\w-]+-gate):\n", block)
            if not found:
                continue
            name = re.search(r"^    name: (.+)$", block, re.M)
            expression = name[1] if name else repr(found[1])
            # The quoted operands an event is not compared with.
            taken = re.findall(r"'([^']+)'", re.sub(r"[!=]= *'[^']*'", "", expression))
            self.assertTrue(taken, expression)
            names.update(taken)
        self.assertEqual(names, set(rerun.GATES))


class Admission(unittest.TestCase):
    """A rerun joins its ref's concurrency group, so a stale one would cancel
    the run of a newer push."""

    def flake(self, **fields):
        return one(job("colour-native", "failure"), GATE, **fields)

    def test_events(self):
        self.assertEqual(self.flake(event="push", head_branch="main", pull_requests=[]).sweep(), [1])
        for event in ("workflow_dispatch", "merge_group"):
            self.assertEqual(self.flake(event=event).sweep(), [])

    def test_superseded_or_closed_pull_request_is_left_alone(self):
        jobs = {1: [job("colour-native", "failure"), GATE]}
        self.assertEqual(API([run()], jobs, head="b" * 40).sweep(), [])
        self.assertEqual(API([run()], jobs, state="closed").sweep(), [])
        self.assertEqual(self.flake(pull_requests=[]).sweep(), [])

    def test_fork_runs_are_left_alone(self):
        # Even when an open pull request with the same head is associated.
        for head in ({"full_name": "someone/tuna-desktop"}, None):
            self.assertEqual(self.flake(head_repository=head).sweep(), [])

    def test_the_pull_request_must_be_the_runs_own(self):
        # Another open pull request can have the same head commit.
        for head in ({"repo": {"full_name": "someone/tuna-desktop"}}, {"repo": None}, {"ref": "other"}):
            with self.subTest(head=head):
                api = self.flake()
                api.pull["head"].update(head)
                self.assertEqual(api.sweep(), [])

    def test_a_change_during_the_sweep_stops_the_rerun(self):
        """Whichever read it comes before, up to the last one."""
        newer = run(2, status="in_progress", conclusion=None, head_sha="b" * 40)

        def push(api):
            # GitHub moves the head first; the new run appears later.
            api.pull["head"]["sha"] = "b" * 40

        def close(api):
            api.pull["state"] = "closed"

        quiet = self.flake()
        self.assertEqual(quiet.sweep(), [1])
        for change in (push, close):
            for when in range(1, quiet.reads + 1):
                with self.subTest(change=change.__name__, read=when):
                    api = self.flake()
                    api.before_read = lambda number: change(api) if number == when else None
                    self.assertEqual(api.sweep(), [])
        # A push to main has no pull request: its newer run is what shows.
        api = self.flake(event="push", head_branch="main", pull_requests=[])
        api.before_reread = lambda: api.runs.update(
            {2: dict(newer, event="push", head_branch="main", pull_requests=[])})
        self.assertEqual(api.sweep(), [])

    def test_only_the_newest_run_of_a_ref(self):
        newer = run(2, status="in_progress", conclusion=None, head_sha="b" * 40)
        api = API([run(), newer], {1: [job("colour-native", "failure"), GATE]})
        self.assertEqual(api.sweep(), [])

    def test_old_failures_are_left_alone(self):
        self.assertEqual(self.flake(updated_at="2026-12-22T01:00:00Z").sweep(), [])

    def test_jobs_beyond_the_first_page_count(self):
        many = [job(f"lane-{n}") for n in range(100)]
        self.assertEqual(one(job("colour-native", "failure"), *many, job("check", "failure")).sweep(), [])


class History(API):
    """Runs with every attempt's jobs: {run id: [attempt 1's jobs, ...]}. An
    attempt given as an exception cannot be read."""

    def get(self, path):
        url = urlsplit(path)
        query = {key: value[0] for key, value in parse_qs(url.query).items()}
        if url.path == "actions/workflows/ci.yml/runs":
            start, end = query["created"].split("..")
            return self.page("workflow_runs", [item for item in self.runs.values()
                                               if start <= item["created_at"] <= end], query)
        found = re.fullmatch(r"actions/runs/(\d+)/attempts/(\d+)/jobs", url.path)
        if not found:
            raise AssertionError(f"unexpected read {path}")
        jobs = self.jobs[int(found[1])][int(found[2]) - 1]
        if isinstance(jobs, Exception):
            raise jobs
        return self.page("jobs", jobs, query)


class Report(unittest.TestCase):
    RANGE = "2026-12-13..2026-12-20"

    def main(self, api, *args):
        """(exit status, stdout, step summary) of the command itself, with
        only the network replaced. Anything but a GET fails the test."""
        def urlopen(request, timeout):
            self.assertEqual(request.get_method(), "GET")
            prefix = f"https://api.github.com/repos/{REPO}/"
            self.assertTrue(request.full_url.startswith(prefix), request.full_url)
            response = mock.MagicMock()
            response.__enter__.return_value.read.return_value = json.dumps(
                api.get(request.full_url.removeprefix(prefix))).encode()
            return response
        with tempfile.TemporaryDirectory() as directory:
            summary = Path(directory) / "summary.md"
            summary.touch()
            env = {"GITHUB_REPOSITORY": REPO, "GH_TOKEN": "x", "GITHUB_STEP_SUMMARY": str(summary)}
            out = io.StringIO()
            with mock.patch.dict(os.environ, env), mock.patch("urllib.request.urlopen", urlopen), \
                    mock.patch.object(sys, "argv", ["tuna-ci-rerun", *args]), \
                    mock.patch.object(rerun, "rerun_failed_jobs", side_effect=AssertionError("posted")), \
                    contextlib.redirect_stdout(out):
                status = rerun.main()
            return status, out.getvalue(), summary.read_text()

    def report(self, *attempts, **fields):
        """The report's output for one run with these attempts' jobs."""
        fields = {"created_at": "2026-12-14T10:00:00Z", "conclusion": "success",
                  "run_attempt": len(attempts), **fields}
        status, out, _ = self.main(History([run(**fields)], {1: list(attempts)}), "--report", self.RANGE)
        self.assertEqual(status, 0)
        return out

    def test_a_recovered_job(self):
        out = self.report([job("check"), job("journey", "failure")], [job("check"), job("journey")])
        self.assertIn(f"Run 1: pull_request {SHA}, 2 attempts, success\n", out)
        self.assertIn("attempt 1: 'journey' failure in 'Run the proof': recovered\n", out)
        self.assertNotIn("'check'", out)
        self.assertIn("'journey': recovered 1, failed again 0\n", out)

    def test_a_job_that_failed_again(self):
        lost = dict(job("check", "failure"), steps=[])
        out = self.report([lost], [job("check", "failure")], [job("check")], event="merge_group")
        self.assertIn("attempt 1: 'check' failure in no failed step: failed again\n", out)
        self.assertIn("attempt 2: 'check' failure in 'Run the proof': recovered\n", out)
        self.assertIn("'check': recovered 1, failed again 1\n", out)
        self.assertIn("1 runs, 1 rerun, 2 additional attempts", out)

    def test_other_outcomes_are_not_failures(self):
        pending = dict(job("check"), status="in_progress", conclusion=None)
        for after, what in (([job("check", "cancelled")], "cancelled"), ([pending], "in_progress"),
                            ([], "absent")):
            with self.subTest(what=what):
                out = self.report([job("check", "failure")], after, conclusion=None, status="in_progress")
                self.assertIn(f"other ({what})\n", out)
                self.assertIn("2 attempts, in_progress\n", out)
                self.assertIn("'check': recovered 0, failed again 0, other 1\n", out)

    def test_a_recovered_gate_names_its_upstream_job(self):
        out = self.report([job("colour-native", "failure"), job("ci-gate", "failure"), GATE],
                          [job("colour-native"), job("ci-gate"), job("proof-lanes")])
        self.assertIn("'ci-gate' failure in 'Run the proof': recovered (consequence)\n", out)
        self.assertIn("'proof-lanes' failure in 'Run the proof': recovered (consequence)\n", out)
        self.assertNotRegex(out, "'colour-native' .*consequence")
        self.assertIn("  'colour-native': recovered 1, failed again 0\n", out)
        self.assertIn("  'ci-gate': recovered 1 (1 as a consequence), failed again 0\n", out)
        self.assertTrue(out.endswith("Recovered ci-gate: 1\n  run 1 attempt 1: 'colour-native' failure\n"), out)

    def test_a_core_apps_only_gate_is_a_consequence(self):
        # A core_apps_only dispatch reports its gate as "core-apps-gate".
        out = self.report([job("native-core-apps-data", "failure"), job("core-apps-gate", "failure")],
                          [job("native-core-apps-data"), job("core-apps-gate")], event="workflow_dispatch")
        self.assertIn("'core-apps-gate' failure in 'Run the proof': recovered (consequence)\n", out)
        # A job's own recoveries come before the gate's.
        self.assertIn("  'native-core-apps-data': recovered 1, failed again 0\n"
                      "  'core-apps-gate': recovered 1 (1 as a consequence), failed again 0\n", out)

    def test_a_sound_gates_only_gate_is_a_consequence(self):
        # A sound_gates_only dispatch reports its gate as "sound-gates-gate".
        out = self.report([job("marlin-vm", "failure"), job("sound-gates-gate", "failure")],
                          [job("marlin-vm"), job("sound-gates-gate")], event="workflow_dispatch")
        self.assertIn("'sound-gates-gate' failure in 'Run the proof': recovered (consequence)\n", out)

    def test_a_cancelled_sibling_neither_recovers_nor_causes(self):
        shards = [job("gtk-shell-shard (1)", "cancelled"), job("gtk-shell-shard (3)", "failure")]
        out = self.report([*shards, job("ci-gate", "failure")],
                          [job("gtk-shell-shard (1)"), job("gtk-shell-shard (3)"), job("ci-gate")])
        self.assertIn("'gtk-shell-shard (1)' cancelled in 'Run the proof': other (success) (consequence)\n", out)
        self.assertNotIn("  'gtk-shell-shard (1)': ", out)
        self.assertIn("  'gtk-shell-shard (3)': recovered 1, failed again 0\n", out)
        self.assertIn("\nCancelled, not counted above: 'gtk-shell-shard (1)' 1\n", out)
        self.assertTrue(out.endswith("Recovered ci-gate: 1\n  run 1 attempt 1: 'gtk-shell-shard (3)' failure\n"), out)

    def test_a_join_red_because_of_its_shard_is_a_consequence(self):
        for name, shard, step in (
                ("journey", "journey-shard (2)", "Require every gate of a full unsharded run"),
                ("gtk-shell", "gtk-shell-shard (3)", "Require every gtk-shell shard to have passed")):
            with self.subTest(name=name):
                red = [job(shard, "timed_out"), job(name, "failure", step), job("ci-gate", "failure")]
                out = self.report(red, red, [job(shard), job(name), job("ci-gate")])
                self.assertIn(f"attempt 2: '{name}' failure in '{step}': recovered (consequence)\n", out)
                self.assertIn(f"  '{shard}': recovered 1, failed again 1\n", out)
                self.assertIn(f"  '{name}': recovered 1 (1 as a consequence), "
                              "failed again 1 (1 as a consequence)\n", out)
                self.assertTrue(out.endswith(f"Recovered ci-gate: 1\n  run 1 attempt 2: '{shard}' timed_out\n"), out)

    def test_a_join_that_failed_its_own_proof_is_a_cause(self):
        out = self.report([job("gtk-shell-shard (3)", "failure"), job("gtk-shell", "failure"),
                           job("ci-gate", "failure")],
                          [job("gtk-shell-shard (3)"), job("gtk-shell"), job("ci-gate")])
        self.assertIn("  'gtk-shell': recovered 1, failed again 0\n", out)
        self.assertTrue(out.endswith("attempt 1: 'gtk-shell-shard (3)' failure, 'gtk-shell' failure\n"), out)

    def test_an_attempt_cancelled_as_a_whole_recovers_nothing(self):
        names = ("check", "journey-shard (1)", "journey", "ci-gate")
        out = self.report([job(name, "cancelled") for name in names], [job(name) for name in names])
        self.assertIn("attempt 1: 'check' cancelled in 'Run the proof': other (success)\n", out)
        self.assertNotRegex(out, r"(?m)^  '.*: recovered \d")
        self.assertTrue(out.endswith("Cancelled, not counted above: 'check' 1, 'ci-gate' 1, 'journey' 1, "
                                     "'journey-shard (1)' 1\nRecovered ci-gate: 0\n"), out)

    def test_a_recovered_gate_names_jobs_that_were_only_cancelled(self):
        # A matrix leg with a name of its own is not known to be a sibling.
        for red, named in ((["native-core-apps-web"], "none failed; cancelled: 'native-core-apps-web'"),
                           (["check", "journey"], "none failed; cancelled: 'check', 'journey'")):
            with self.subTest(red=red):
                out = self.report([*[job(name, "cancelled") for name in red], job("ci-gate", "failure")],
                                  [*map(job, red), job("ci-gate")])
                self.assertIn("'ci-gate' failure in 'Run the proof': recovered (consequence)\n", out)
                self.assertTrue(out.endswith(f"Recovered ci-gate: 1\n  run 1 attempt 1: {named}\n"), out)
        out = self.report([job("native-core-apps-web", "cancelled"), job("native-core-apps-data", "failure"),
                           job("ci-gate", "failure")],
                          [job("native-core-apps-web"), job("native-core-apps-data"), job("ci-gate")])
        self.assertTrue(out.endswith("attempt 1: 'native-core-apps-data' failure; "
                                     "cancelled: 'native-core-apps-web'\n"), out)

    def test_a_recovered_gate_with_none_red(self):
        out = self.report([job("check"), job("ci-gate", "failure")], [job("check"), job("ci-gate")])
        self.assertNotIn("consequence", out)
        self.assertTrue(out.endswith("Recovered ci-gate: 1\n  run 1 attempt 1: none red\n"), out)

    def test_an_unreadable_attempt_is_counted(self):
        gone = urllib.error.HTTPError("", 404, "Not Found", None, None)
        out = self.report([job("check", "failure")], gone, [job("check")])
        self.assertIn("attempt 2: unreadable (HTTP Error 404: Not Found)\n", out)
        self.assertIn("other (unreadable)\n", out)
        self.assertIn("2 additional attempts, 1 unreadable attempts", out)

    def test_a_range_of_several_days(self):
        def at(run_id, created, **fields):
            return run(run_id, created_at=created, **{"run_attempt": 2, **fields})
        runs = [at(1, "2026-12-12T23:59:59Z"), at(2, "2026-12-13T00:00:00Z"),
                at(3, "2026-12-16T12:00:00Z", event="workflow_dispatch"),
                at(4, "2026-12-20T23:59:59Z", conclusion="success"), at(5, "2026-12-21T00:00:00Z"),
                at(6, "2026-12-16T12:00:00Z", run_attempt=1)]
        api = History(runs, {n: [[job("check", "failure")], [job("check")]] for n in range(1, 6)})
        reads, get = [], api.get

        def twice(path):
            # A run can show up in two listings; it still counts once.
            reads.append(path)
            page = get(path)
            if "created=2026-12-17" in path:
                page = {"total_count": 1, "workflow_runs": [copy.deepcopy(api.runs[3])]}
            return page
        api.get = twice
        _, out, summary = self.main(api, "--report", self.RANGE)
        self.assertEqual(re.findall(r"^Run (\d+)", out, re.M), ["2", "3", "4"])
        self.assertEqual(sum("created=" in path for path in reads), 8)
        self.assertIn("4 runs, 3 rerun, 3 additional attempts, 0 unreadable attempts", out)
        # The totals come last, and are what the step summary holds.
        totals = summary.split("```")[1].removeprefix("text\n")
        self.assertIn("'check': recovered 3, failed again 0", totals)
        self.assertTrue(out.endswith(totals))
        self.assertNotIn("Run 2", totals)

    def refused(self, *args):
        error = io.StringIO()
        with contextlib.redirect_stderr(error), self.assertRaises(SystemExit) as stopped:
            self.main(History([], {}), *args)
        self.assertEqual(stopped.exception.code, 2)
        return error.getvalue()

    def test_invalid_ranges_are_refused(self):
        for text in ("", "2026-12-13", "2026-12-13..", "2026-12-13...2026-12-20", "2026-12-32..2026-12-33",
                     "20261213..20261220", "2026-12-20..2026-12-13", "2026-12-01..2026-12-15",
                     "2026-12-13..2026-12-20&x=1", "2026-12-13..2026-12-20\n"):
            with self.subTest(text=text):
                self.assertIn("argument --report", self.refused(f"--report={text}"))
        self.assertEqual(self.main(History([], {}), "--report=2026-12-01..2026-12-14")[0], 0)

    def test_report_with_apply_is_refused(self):
        for args in (("--apply", "--report", self.RANGE), ("--report", self.RANGE, "--apply")):
            self.assertIn("not allowed with", self.refused(*args))

    def test_report_never_posts(self):
        # A run the sweep would rerun; main() also refuses any non-GET above.
        api = History([run(created_at="2026-12-14T10:00:00Z", run_attempt=2)],
                      {1: [[job("colour-native", "failure"), GATE]] * 2})
        with mock.patch.object(rerun, "sweep", side_effect=AssertionError("swept")):
            self.assertEqual(self.main(api, "--report", self.RANGE)[0], 0)
        self.assertEqual(api.posted, [])


ENTRY = ("- job: colour-native\n  issue: https://github.com/tuna-os/tuna-desktop/issues/2112\n"
         "  expires: 2026-12-31\n")


class Quarantine(unittest.TestCase):
    def test_expiry(self):
        for day, active in ((31, {"colour-native"}), (30, {"colour-native"})):
            self.assertEqual(rerun.active(rerun.parse(ENTRY), datetime.date(2026, 12, day)), active)
        self.assertEqual(rerun.active(rerun.parse(ENTRY), datetime.date(2027, 1, 1)), set())

    def test_malformed_lists_are_refused(self):
        for text in (ENTRY.replace("2026-12-31", "soon"), ENTRY.replace("  expires: 2026-12-31\n", ""),
                     ENTRY.replace("https://github.com/tuna-os/tuna-desktop/issues/2112", "TODO"),
                     ENTRY + ENTRY, ENTRY + "  owner: x\n", "  job: x\n"):
            with self.subTest(text=text), self.assertRaises(ValueError):
                rerun.parse(text)

    def test_an_entry_whose_issue_is_closed_is_reported(self):
        other = ENTRY.replace("colour-native", "journey").replace("2112", "7")
        entries = rerun.parse(ENTRY + other)
        states, read = {"2112": "open", "7": "closed"}, []

        def get(repo, path):
            read.append((repo, path))
            return {"state": states[path.split("/")[1]]}
        found = rerun.untracked(entries, get)
        self.assertEqual(read, [(REPO, "issues/2112"), (REPO, "issues/7")])
        self.assertEqual(len(found), 1)
        self.assertRegex(found[0], r"^journey .*issues/7 is closed")

    def test_an_unreadable_issue_is_reported_not_fatal(self):
        def get(repo, path):
            raise urllib.error.URLError("down")
        self.assertRegex(rerun.untracked(rerun.parse(ENTRY), get)[0], "could not be read")

    def test_repository_list_names_real_jobs(self):
        entries = rerun.parse((ROOT / ".github/flaky-jobs.yml").read_text())
        listed = {entry["job"] for entry in entries}
        self.assertLessEqual(FLAKY - {"ci-gate"}, listed)
        # A gate only reports other jobs' results: quarantine the flaky job.
        self.assertFalse(listed.intersection(rerun.GATES))
        workflow = (ROOT / ".github/workflows/ci.yml").read_text()
        for name in [entry["job"].split(" (")[0] for entry in entries] + list(rerun.JOINS):
            self.assertIn(f"\n  {name}:\n", workflow)


if __name__ == "__main__":
    unittest.main()
