#!/usr/bin/env python3
"""tuna-push-battery-report on canned API data (#3672)."""
import datetime
import importlib.machinery
import importlib.util
import json
import re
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


def job(name, conclusion="success", minutes=1, labels=("ubuntu-24.04",), **more):
    return {"name": name, "conclusion": conclusion, "started_at": "2026-12-27T00:00:00Z",
            "completed_at": f"2026-12-27T00:{minutes:02d}:00Z", "labels": list(labels), **more}


def full(*jobs):
    return [job(name) for name in FILLER] + list(jobs)


def run(number, sha, day, event="push", at="00:00:00", **more):
    return {"id": number, "run_number": number, "head_sha": sha, "event": event, "status": "completed",
            "conclusion": "success", "run_attempt": 1, "created_at": f"2026-12-{day}T{at}Z",
            "updated_at": f"2026-12-{day}T23:00:00Z", "html_url": f"https://x/runs/{number}", **more}


class Api:
    """Answers the report's GET paths from canned data, one page at a time."""

    def __init__(self, push, jobs, others=(), commits=(), pulls=None, broken=(), error="HTTP 502"):
        self.push, self.jobs, self.others = push, jobs, list(others)
        self.commits, self.pulls, self.broken, self.calls = list(commits), pulls or {}, broken, []
        self.error, self.remaining = error, 1000

    def __call__(self, path):
        if path == "rate_limit":  # Free: it does not count against the limit.
            return {"resources": {"core": {"remaining": self.remaining - len(self.calls)}}}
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
    def collect(self, api, since="2026-12-27", until="2026-12-28", **options):
        return m.collect(api, "o/r", since, until, **options)

    def test_full_and_light_runs_and_their_minutes(self):
        report = self.collect(scenario())
        # Run 1 is before the range: it is the baseline, not a reported run.
        self.assertEqual([r["id"] for r in report["full_runs"]], [3])
        self.assertEqual([r["id"] for r in report["light_runs"]], [2])
        self.assertEqual(report["full_runs"][0]["minutes"], 21 + 5 * 2)
        self.assertEqual(report["light_runs"][0]["minutes"], 7)
        self.assertEqual(report["minutes_by_job"]["check"], {"hosted": {"full": 0, "light": 7}})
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

    def test_a_job_cancelled_after_it_started_in_a_full_run_is_listed(self):
        api = scenario()
        # hung ran until its timeout; queued-only never reached a runner. ci.yml
        # turns fail-fast off on push, so a failed sibling does not explain leg (2).
        api.jobs[3] = full(job("hung", "cancelled", 45, runner_name="r"), job("queued-only", "cancelled"),
                           job("leg (1)", "failure"), job("leg (2)", "cancelled", steps=[{"number": 1}]),
                           job("ci-gate", "cancelled", runner_name="r"))
        report = self.collect(api)
        self.assertEqual(report["full_runs"][0]["cancelled_jobs"], ["hung", "leg (2)"])
        self.assertEqual([(c["job"], c["url"], c["covered_commits"]) for c in report["cancelled"]],
                         [(name, "https://x/runs/3", ["b", "c"]) for name in ("hung", "leg (2)")])
        self.assertEqual(classes(report), {"leg (1)": m.NOT_RUN})
        text = m.markdown(report)
        self.assertIn("cancelled after starting in a full run, cause unknown: 2", text)
        self.assertIn("- `hung`: https://x/runs/3", text)
        self.assertIn("cancelled: hung, leg (2)", text)

    def test_fail_fast_cannot_stop_a_leg_of_a_push_run(self):
        workflow = (ROOT / ".github/workflows/ci.yml").read_text()
        found = re.findall(r"^ +fail-fast: (.*)$", workflow, re.MULTILINE)
        self.assertEqual(len(found), len(re.findall(r"^ +matrix:", workflow, re.MULTILINE)))
        self.assertLessEqual(set(found), {"false", "${{ github.event_name == 'pull_request' }}"})

    def test_a_job_that_did_not_finish_before_merge_is_unknown(self):
        started = {"runner_name": "r"}
        for conclusion, more, expected in (("cancelled", started, m.UNKNOWN), (None, started, m.UNKNOWN),
                                           ("cancelled", {}, m.NOT_RUN), ("skipped", {}, m.NOT_RUN)):
            with self.subTest(conclusion=conclusion, more=more):
                api = scenario()
                api.jobs[10] = [job("passed", conclusion, 45, **more)]
                api.jobs[11] = [job("passed", conclusion, 45, **more)]
                report = self.collect(api)
                self.assertEqual(classes(report)["passed"], expected)
                self.assertEqual("passed" in [c["job"] for c in report["push_only_catches"]], expected == m.NOT_RUN)
                self.assertEqual(any("passed cannot be judged" in n for n in report["incomplete"]),
                                 expected == m.UNKNOWN)

    def test_a_pass_or_a_failure_outweighs_a_cancelled_attempt_before_merge(self):
        for other, expected in (("success", m.PASSED), ("failure", m.BEFORE_MERGE)):
            api = scenario()
            api.jobs[10] = [job("passed", "cancelled", runner_name="r"), job("passed", other)]
            self.assertEqual(classes(self.collect(api))["passed"], expected)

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
        self.assertIn("actions/runs/1/jobs", api.calls[-1])  # nothing after it
        self.assertEqual(set(classes(report).values()), {m.UNKNOWN})
        self.assertEqual(len(report["incomplete"]), 2)

    def test_no_known_previous_full_run_is_unknown(self):
        for api in (scenario(broken=("actions/runs/1/jobs",)), scenario(push=[run(3, "c", 27)])):
            report = self.collect(api)
            self.assertEqual(set(classes(report).values()), {m.UNKNOWN})
            self.assertTrue(report["incomplete"])

    def test_runs_jobs_and_commits_are_paginated(self):
        shas = ["a"] + [f"m{i}" for i in range(120)] + ["c"]
        push = [run(1, "a", 26), run(3, "c", 28)] + [run(1000 + i, "x", 27) for i in range(105)]
        api = scenario(push=push, commits=chain(*shas), others=[], pulls={})
        api.jobs.update({1000 + i: [job("check")] for i in range(105)})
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

    def test_runs_that_never_started_are_not_light_runs(self):
        # 4 is superseded: cancelled while pending, as 5 was pushed. 6 has only
        # a job that never reached a runner. 7 was cancelled after it started.
        push = [run(1, "a", 26), run(2, "b", 27, at="01:00:00"),
                run(4, "x", 27, at="02:00:00", conclusion="cancelled", updated_at="2026-12-27T03:00:02Z"),
                run(5, "x", 27, at="03:00:00"),
                run(6, "x", 27, at="04:00:00", conclusion="cancelled"),
                run(7, "x", 27, at="05:00:00", conclusion="cancelled"),
                run(3, "c", 27, at="06:00:00")]
        api = scenario(push=push)
        api.jobs.update({5: [job("check")], 6: [job("check", "cancelled", 9), job("s", "skipped")],
                         7: [job("check", "cancelled", 4, runner_name="r"), job("late", "cancelled", 9)]})
        report = self.collect(api)
        self.assertEqual([r["id"] for r in report["light_runs"]], [2, 5, 7])
        self.assertEqual(report["light_runs"][-1]["minutes"], 4)
        self.assertEqual(report["superseded_runs"], 2)
        self.assertFalse(any("actions/runs/4/jobs" in path for path in api.calls))
        self.assertIn("2 push runs never started", m.markdown(report))

    def test_hosted_and_self_hosted_minutes_are_apart(self):
        api = scenario()
        api.jobs[2] = [job("check", minutes=7), job("gate", minutes=2, labels=["tuna-ci-24.04"]),
                       job("old", minutes=3, labels=[])]
        report = self.collect(api)
        self.assertEqual(report["light_runs"][0]["runner_minutes"],
                         {"hosted": 7, "self-hosted": 2, "unknown": 3})
        self.assertEqual(report["minutes_by_job"]["gate"], {"self-hosted": {"full": 0, "light": 2}})
        text = m.markdown(report)
        self.assertIn("1 light runs, runner-minutes: 7.0 hosted, 2.0 self-hosted, 3.0 unknown", text)
        self.assertIn("| gate | self-hosted | 0.0 | 2.0 |", text)

    def test_the_request_cap_holds_and_the_unread_part_is_reported(self):
        shas = ["a"] + [f"m{i}" for i in range(60)]
        push = [run(1, "a", 26)] + [run(i + 2, sha, 27, at=f"00:{i:02d}:00") for i, sha in enumerate(shas[1:])]
        api = scenario(push=push, commits=chain(*shas), others=[], pulls={})
        api.jobs = {r["id"]: full(job("red", "failure" if r["id"] % 2 else "success")) for r in push}
        report = self.collect(api, max_requests=40)
        self.assertEqual(len(api.calls), 40)
        self.assertEqual(report["requests"], 40)
        read = [r["id"] for r in report["full_runs"]]
        self.assertEqual(read[-1], 61)  # the newest runs are read first
        self.assertLess(len(read), 60)
        # One note says why it stopped and what is left, not one per request.
        self.assertLessEqual(len(report["incomplete"]), 3)
        self.assertIn(f"{60 - len(read)} push runs in the range were not read", " ".join(report["incomplete"]))
        self.assertIn("The data is incomplete", m.markdown(report))

    def test_leaves_a_reserve_of_the_token_budget_for_ci(self):
        for remaining, used in ((m.RESERVE + 3, 3), (m.RESERVE - 1, 0)):
            api = scenario()
            api.remaining = remaining
            report = self.collect(api)
            self.assertEqual(len(api.calls), used)
            self.assertIn(str(m.RESERVE), " ".join(report["incomplete"]))

    def test_the_pull_request_head_of_a_merge_commit_costs_no_request(self):
        commits = chain("a", "b", "c")
        commits[-1]["parents"].append({"sha": "head-c"})
        api = scenario(commits=commits)
        self.assertEqual(classes(self.collect(api))["passed"], m.PASSED)
        self.assertFalse(any("commits/c/pulls" in path for path in api.calls))

    def test_a_truncated_listing_matters_only_inside_the_range(self):
        for oldest, incomplete in ((26, False), (27, True)):
            api = scenario(push=[run(1, "a", oldest), run(2, "b", 27), run(3, "c", 27)])

            def truncated(path, api=api):
                body = api(path)
                if "event=push" in path:
                    body["total_count"] += 1
                return body

            report = self.collect(truncated)
            self.assertEqual(any("push runs are listed" in n for n in report["incomplete"]), incomplete)

    def test_empty_dates_are_yesterday(self):
        today = datetime.date(2026, 12, 29)
        self.assertEqual(m.date_range("", "", today), ("2026-12-28", "2026-12-28"))
        self.assertEqual(m.date_range("", "2026-12-20", today), ("2026-12-20", "2026-12-20"))
        self.assertEqual(m.date_range("2026-12-26", "", today), ("2026-12-26", "2026-12-28"))
        self.assertEqual(m.date_range("2026-12-29", "", today), ("2026-12-29", "2026-12-29"))
        with self.assertRaises(ValueError):
            m.date_range("2026-12-29", "2026-12-28", today)

    def test_the_api_is_only_read(self):
        with mock.patch.object(m.subprocess, "run") as call:
            call.return_value = mock.Mock(returncode=0, stdout="{}")
            m.gh_api("repos/o/r")
        self.assertEqual(call.call_args.args[0], ["gh", "api", "--method", "GET", "repos/o/r"])


if __name__ == "__main__":
    unittest.main()
