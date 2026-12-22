#!/usr/bin/env python3
"""Offline tests for the classify-then-rerun-once sweep (no API calls)."""
import copy
import datetime
import importlib.machinery
import importlib.util
from pathlib import Path
import re
import sys
import unittest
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


class Admission(unittest.TestCase):
    """A rerun joins its ref's concurrency group, so a stale one could hold
    up the run of a newer push."""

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
        self.assertLessEqual(FLAKY, {entry["job"] for entry in entries})
        workflow = (ROOT / ".github/workflows/ci.yml").read_text()
        for name in [entry["job"].split(" (")[0] for entry in entries] + list(rerun.JOINS):
            self.assertIn(f"\n  {name}:\n", workflow)


if __name__ == "__main__":
    unittest.main()
