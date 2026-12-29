#!/usr/bin/env python3
"""tuna-push-battery-report on canned API data (#3672)."""
import importlib.machinery
import importlib.util
import json
import tempfile
import unittest
from pathlib import Path
from unittest import mock
from urllib.parse import parse_qs, urlsplit

ROOT = Path(__file__).resolve().parents[2]
_loader = importlib.machinery.SourceFileLoader("push_report", str(ROOT / "scripts/tuna-push-battery-report"))
_spec = importlib.util.spec_from_loader(_loader.name, _loader)
m = importlib.util.module_from_spec(_spec)
_loader.exec_module(m)

FILLER = [f"filler-{i}" for i in range(21)]


def job(name, conclusion="success", minutes=1):
    return {"name": name, "conclusion": conclusion, "started_at": "2026-12-27T00:00:00Z",
            "completed_at": f"2026-12-27T00:{minutes:02d}:00Z"}


def full(*jobs):
    return [job(name) for name in FILLER] + list(jobs)


def run(number, sha, day, event="push"):
    return {"id": number, "run_number": number, "head_sha": sha, "event": event, "status": "completed",
            "run_attempt": 1, "created_at": f"2026-12-{day}T00:00:00Z", "html_url": f"https://x/runs/{number}"}


class Api:
    """Answers the report's GET paths from canned data, one page at a time."""

    def __init__(self, push, jobs, others=(), commits=(), pulls=None, broken=(), error="HTTP 502"):
        self.push, self.jobs, self.others = push, jobs, list(others)
        self.commits, self.pulls, self.broken, self.calls = list(commits), pulls or {}, broken, []
        self.error = error

    def __call__(self, path):
        self.calls.append(path)
        url = urlsplit(path)
        query = {key: value[0] for key, value in parse_qs(url.query).items()}
        parts = url.path.split("/")[3:]
        if any(text in path for text in self.broken):
            raise m.ApiError(self.error)

        def page(items):
            size, number = int(query["per_page"]), int(query["page"])
            return items[(number - 1) * size:number * size]

        if parts[-1] == "jobs":
            jobs = self.jobs[int(parts[2])]
            return {"total_count": len(jobs), "jobs": page(jobs)}
        if parts[-1] == "runs":
            if "head_sha" in query:
                runs = [r for r in self.others if r["head_sha"] == query["head_sha"] and r["event"] == query["event"]]
            else:
                since, until = query["created"].split("..")
                runs = [r for r in self.push if since <= r["created_at"][:10] <= until]
            return {"total_count": len(runs), "workflow_runs": page(runs)}
        if parts[0] == "compare":
            base, head = parts[1].split("...")
            shas = [c["sha"] for c in self.commits]
            commits = self.commits[shas.index(base) + 1:shas.index(head) + 1]
            return {"total_commits": len(commits), "commits": page(commits)}
        if parts[-1] == "pulls":
            return page(self.pulls.get(parts[1], []))
        raise AssertionError(path)


def chain(*shas):
    return [{"sha": sha, "parents": [{"sha": parent}]} for parent, sha in zip(("root",) + shas, shas)]


def scenario(**changes):
    """A full run on a, a light run on b, a full run on c."""
    failing = ["standing", "queued", "passed", "unrun", "ci-gate"]
    push = [run(1, "a", 26), run(2, "b", 27), run(3, "c", 27)]
    jobs = {
        1: full(job("standing", "failure"), *[job(n) for n in failing[1:-1]]),
        2: [job("check", minutes=7), job("marlin-vm", "skipped", 50)],
        3: full(*[job(n, "failure", 2) for n in failing]),
        # merge group of b, and the pull request of c
        10: [job("queued", "failure"), job("passed"), job("unrun", "skipped")],
        11: [job("passed"), job("queued")],
    }
    data = dict(push=push, jobs=jobs, commits=chain("a", "b", "c"),
                others=[run(10, "b", 27, "merge_group"), run(11, "head-c", 27, "pull_request")],
                pulls={"c": [{"number": 5, "merged_at": "x", "head": {"sha": "head-c"}}]})
    data.update(changes)
    return Api(**data)


def classes(report, number=3):
    found = next(r for r in report["full_runs"] if r["id"] == number)
    return {f["job"]: f["classification"] for f in found["failed_jobs"]}


class Report(unittest.TestCase):
    def collect(self, api, since="2026-12-27", until="2026-12-28"):
        return m.collect(api, "o/r", since, until)

    def test_full_and_light_runs_and_their_minutes(self):
        report = self.collect(scenario())
        # Run 1 is before the range: it is the baseline, not a reported run.
        self.assertEqual([r["id"] for r in report["full_runs"]], [3])
        self.assertEqual([r["id"] for r in report["light_runs"]], [2])
        self.assertEqual(report["full_runs"][0]["minutes"], 21 + 5 * 2)
        self.assertEqual(report["light_runs"][0]["minutes"], 7)
        self.assertEqual(report["minutes_by_job"]["check"], {"full": 0, "light": 7})
        self.assertNotIn("marlin-vm", report["minutes_by_job"])

    def test_more_than_twenty_jobs_not_skipped_is_full(self):
        twenty = [job(f"j{i}") for i in range(20)] + [job("s", "skipped")]
        self.assertFalse(m.is_full(twenty))
        self.assertTrue(m.is_full(twenty + [job("k")]))

    def test_each_classification(self):
        report = self.collect(scenario())
        # ci-gate only repeats other jobs' verdicts.
        self.assertEqual(classes(report), {"standing": m.STANDING, "queued": m.BEFORE_MERGE,
                                           "passed": m.PASSED, "unrun": m.NOT_RUN})
        self.assertEqual(report["full_runs"][0]["covered_commits"], ["b", "c"])
        self.assertEqual([c["job"] for c in report["push_only_catches"]], ["passed", "unrun"])
        self.assertEqual(report["incomplete"], [])

    def test_passed_needs_a_pass_on_every_covered_commit(self):
        api = scenario()
        api.jobs[10] = [job("queued", "failure")]
        report = self.collect(api)
        self.assertEqual(classes(report)["passed"], m.NOT_RUN)

    def test_missing_data_is_reported_and_never_a_pass(self):
        for broken in ("actions/runs/11/jobs", "/commits/b/pulls", "compare/"):
            with self.subTest(broken=broken):
                report = self.collect(scenario(broken=(broken,)))
                self.assertEqual(classes(report)["passed"], m.UNKNOWN)
                self.assertEqual(report["push_only_catches"], [])
                self.assertTrue(report["incomplete"])

    def test_a_spent_rate_limit_stops_the_requests(self):
        api = scenario(broken=("actions/runs/1/jobs",), error="HTTP 403: API rate limit exceeded")
        report = self.collect(api)
        self.assertEqual(report["full_runs"], [])
        self.assertEqual(sum("/jobs" in path for path in api.calls), 1)
        self.assertEqual(len(report["incomplete"]), 3)

    def test_no_known_previous_full_run_is_unknown(self):
        for api in (scenario(broken=("actions/runs/1/jobs",)), scenario(push=[run(3, "c", 27)])):
            report = self.collect(api)
            self.assertEqual(set(classes(report).values()), {m.UNKNOWN})
            self.assertTrue(report["incomplete"])

    def test_runs_jobs_and_commits_are_paginated(self):
        shas = ["a"] + [f"m{i}" for i in range(120)] + ["c"]
        push = [run(1, "a", 26), run(3, "c", 27)] + [run(1000 + i, "x", 27) for i in range(105)]
        api = scenario(push=push, commits=chain(*shas), others=[], pulls={})
        api.jobs.update({1000 + i: [] for i in range(105)})
        api.jobs[3] = [job(f"j{i}") for i in range(100)] + [job("late", "failure")]
        report = self.collect(api)
        self.assertEqual(len(report["light_runs"]), 105)
        self.assertEqual(classes(report), {"late": m.NOT_RUN})
        self.assertEqual(len(report["full_runs"][0]["covered_commits"]), 121)
        # Jobs are fetched once per run: one call a page.
        self.assertEqual(sum("actions/runs/3/jobs" in path for path in api.calls), 2)

    def test_writes_markdown_and_json(self):
        with tempfile.TemporaryDirectory() as out, mock.patch.object(m, "gh_api", scenario()):
            self.assertEqual(m.main(["--since", "2026-12-27", "--until", "2026-12-28",
                                     "--repo", "o/r", "--out", out]), 0)
            saved = json.loads((Path(out) / "report.json").read_text())
            text = (Path(out) / "report.md").read_text()
        self.assertEqual(saved["counts"][m.PASSED], 1)
        self.assertIn("caught only by the push battery: 2", text)
        self.assertIn("https://x/runs/3", text)

    def test_empty_dates_are_the_last_seven_days(self):
        self.assertEqual(m.date_range("", "2026-12-28"), ("2026-12-22", "2026-12-28"))

    def test_the_api_is_only_read(self):
        with mock.patch.object(m.subprocess, "run") as call:
            call.return_value = mock.Mock(returncode=0, stdout="{}")
            m.gh_api("repos/o/r")
        self.assertEqual(call.call_args.args[0], ["gh", "api", "--method", "GET", "repos/o/r"])


if __name__ == "__main__":
    unittest.main()
