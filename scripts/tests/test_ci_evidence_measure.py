#!/usr/bin/env python3
"""Offline tests for scripts/ci-evidence-measure: canned API payloads only."""
import contextlib
import datetime
import importlib.machinery
import importlib.util
import io
import json
from pathlib import Path
import re
import sys
import tempfile
import unittest
import urllib.error
import urllib.parse

SCRIPTS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(SCRIPTS))
loader = importlib.machinery.SourceFileLoader("ci_evidence_measure", str(SCRIPTS / "ci-evidence-measure"))
spec = importlib.util.spec_from_loader(loader.name, loader)
tool = importlib.util.module_from_spec(spec)
loader.exec_module(tool)

SPLIT = "2026-12-22T05:22:51Z"
DONE = "2027-01-02T00:00:00Z"
UPLOAD = "Run actions/upload-artifact@v7.0.2"


def at(text):
    return tool.parse_time(text)


def clock(minute, second=0):
    return tool.stamp(at("2026-12-20T10:00:00Z") + datetime.timedelta(minutes=minute, seconds=second))


def run(run_id, created="2026-12-20T10:00:00Z", event="push", conclusion="success", **fields):
    return {"id": run_id, "created_at": created, "event": event, "status": "completed",
            "conclusion": conclusion, "run_attempt": 1, **fields}


def step(name=UPLOAD, start=0, end=30, conclusion="success", number=5):
    """Times are seconds after minute 0."""
    return {"name": name, "number": number, "conclusion": conclusion,
            "started_at": None if start is None else clock(0, start),
            "completed_at": None if end is None else clock(0, end)}


def job(name="check", start=0, end=10, conclusion="success", steps=(), labels=("ubuntu-24.04",), **fields):
    """Times are minutes. Without a created_at field the job started as soon as it was created."""
    return {"id": hash((name, start, end)), "name": name, "conclusion": conclusion, "labels": list(labels),
            "runner_name": "runner", "steps": list(steps),
            "created_at": None if start is None else clock(start),
            "started_at": None if start is None else clock(start),
            "completed_at": None if end is None else clock(end), **fields}


class API:
    """Answers the two listings as GitHub does, created= inclusive at both ends."""

    def __init__(self, runs, jobs=None):
        self.runs, self.jobs, self.paths = runs, jobs or {}, []

    def __call__(self, path):
        self.paths.append(path)
        url = urllib.parse.urlsplit(path)
        query = {key: value[0] for key, value in urllib.parse.parse_qs(url.query).items()}
        first = (int(query["page"]) - 1) * int(query["per_page"])
        window = slice(first, first + int(query["per_page"]))
        if url.path.endswith("/jobs"):
            jobs = self.jobs.get(int(url.path.split("/")[2]), [job()])
            if jobs is None:
                raise urllib.error.HTTPError(path, 404, "Not Found", None, io.BytesIO())
            return {"total_count": len(jobs), "jobs": jobs[window]}
        low, high = map(at, query["created"].split(".."))
        found = [item for item in self.runs if low <= at(item["created_at"]) <= high]
        return {"total_count": len(found), "workflow_runs": found[:tool.LISTING_CAP][window]}


def build(runs, jobs=None, now=DONE, cap=100, days=7):
    return tool.build(API(runs, jobs), "o/r", "ci.yml", at(SPLIT), days, cap, at(now))


def scope(runs, jobs=None, name="overall", window="before", **options):
    return build(runs, jobs, **options)["windows"][window]["scopes"][name]


class Windows(unittest.TestCase):
    def test_boundaries_are_half_open(self):
        report = build([run(1, "2026-12-15T05:22:50Z"), run(2, "2026-12-15T05:22:51Z"),
                        run(3, "2026-12-22T05:22:50Z"), run(4, "2026-12-22T05:22:51Z"),
                        run(5, "2026-12-29T05:22:50Z"), run(6, "2026-12-29T05:22:51Z")])
        listed = {label: window["scopes"]["overall"]["runs"]["listed"]
                  for label, window in report["windows"].items()}
        self.assertEqual(listed, {"before": 2, "after": 2})
        self.assertFalse(report["partial"])
        self.assertNotIn("PARTIAL", tool.markdown(report))

    def test_open_after_window_is_partial(self):
        report = build([run(1)], now="2026-12-23T17:22:51Z")
        after = report["windows"]["after"]
        self.assertTrue(report["partial"])
        self.assertEqual((after["hours_covered"], after["hours_planned"]), (36, 168))
        text = tool.markdown(report)
        self.assertIn("(PARTIAL)", text.splitlines()[0])
        self.assertIn("covers 36.0 of 168 hours; it ends 2026-12-29T05:22:51Z", text)

    def test_partial_window_is_averaged_over_the_hours_it_covers(self):
        after = scope([run(1, "2026-12-22T06:00:00Z")], window="after", now="2026-12-22T17:22:51Z")
        self.assertAlmostEqual(after["job_minutes_per_day"], 20)

    def test_split_must_be_in_the_past(self):
        with self.assertRaises(ValueError):
            build([], now=SPLIT)


class Listing(unittest.TestCase):
    def test_lists_one_day_at_a_time(self):
        api = API([])
        tool.list_runs(api, "ci.yml", at("2026-12-15T05:22:51Z"), at(SPLIT))
        self.assertEqual(len(api.paths), 7)
        self.assertIn("created=2026-12-15T05%3A22%3A51Z..2026-12-16T05%3A22%3A50Z&", api.paths[0])

    def test_a_day_over_the_listing_cap_is_split_not_truncated(self):
        start = at("2026-12-20T00:00:00Z")
        runs = [run(n, tool.stamp(start + datetime.timedelta(seconds=n * 50))) for n in range(1700)]
        found = tool.list_runs(API(runs), "ci.yml", start, start + datetime.timedelta(days=1))
        self.assertEqual([item["id"] for item in found], list(range(1700)))

    def test_short_listings_are_errors(self):
        with self.assertRaises(ValueError):
            tool.list_slice(lambda _: {"total_count": 2, "workflow_runs": []}, "ci.yml", at(SPLIT), at(DONE))
        with self.assertRaises(ValueError):
            tool.list_jobs(lambda _: {"total_count": 2, "jobs": []}, 1)

    def test_all_job_pages_are_read(self):
        jobs = [job(f"j{n}") for n in range(130)]
        self.assertEqual(len(tool.list_jobs(API([], {1: jobs}), 1)), 130)

    def test_jobs_copied_by_a_partial_rerun_count_once(self):
        copied = [job("a", id=1), job("a", id=2), job("b", id=3), job("b", 20, 30, id=4)]
        self.assertEqual([item["id"] for item in tool.unique_jobs(copied)], [1, 3, 4])

    def test_the_original_of_a_copied_job_is_kept_in_any_listing_order(self):
        original = job("a", 10, 20, id=1, created_at=clock(0), steps=[step()])
        # A copy need not agree on anything but the name and the two run times.
        copies = {"created later": {"created_at": clock(60)}, "created before the start": {"created_at": clock(5)},
                  "no creation time": {"created_at": None}, "same creation time": {"created_at": clock(0)}}
        for label, fields in copies.items():
            copy = job("a", 10, 20, id=2, labels=(), **fields)
            for listed in ([original, copy], [copy, original]):
                with self.subTest(label, first=listed[0]["id"]):
                    self.assertEqual(tool.unique_jobs(listed), [original])
                    measured = scope([run(1)], {1: listed})
                    self.assertEqual(measured["queue_wait_seconds"], {"n": 1, "median": 600, "p90": 600})
                    self.assertEqual(measured["upload_seconds"]["hosted"]["steps"], 1)


class Sampling(unittest.TestCase):
    def test_even_and_deterministic(self):
        items = list(range(10))
        self.assertEqual(tool.sample(items, 4), [0, 2, 5, 7])
        self.assertEqual(tool.sample(items, 4), tool.sample(items, 4))
        self.assertEqual(tool.sample(items, 10), items)
        self.assertEqual(len(set(tool.sample(list(range(1001)), 300))), 300)

    def test_order_of_the_listing_does_not_matter(self):
        runs = [run(n, clock(n)) for n in range(1, 10)]
        results = []
        for listed in (runs, runs[::-1]):
            api = API(listed)
            tool.build(api, "o/r", "ci.yml", at(SPLIT), 7, 3, at(DONE))
            results.append([path for path in api.paths if "/jobs" in path])
        self.assertEqual(results[0], results[1])
        self.assertEqual(len(results[0]), 3)

    def test_sampled_figures_are_scaled_and_marked(self):
        report = build([run(n, clock(n)) for n in range(1, 11)], cap=5)
        before = report["windows"]["before"]["scopes"]["overall"]
        self.assertEqual((before["runs"]["sampled"], before["runs"]["total"]), (5, 10))
        self.assertAlmostEqual(before["job_minutes_per_day"], 10 * 10 / 7)
        text = tool.markdown(report)
        self.assertIn("| Job-minutes per day | 14.3 est. (5/10 runs) |", text)
        self.assertIn("| Peak concurrent job slots | ≥ 5 (5/10 runs) |", text)

    def test_complete_figures_are_not_marked(self):
        text = tool.markdown(build([run(1)]))
        self.assertIn("| Job-minutes per day | 1.4 (1/1 runs) |", text)
        self.assertIn("| Peak concurrent job slots | 1 (1/1 runs) |", text)


class Measures(unittest.TestCase):
    def test_peak_concurrency(self):
        self.assertEqual(tool.peak_concurrency([job("a", 0, 10), job("b", 5, 15), job("c", 9, 12)]), 3)
        self.assertEqual(tool.peak_concurrency([job("a", 0, 10), job("b", 10, 20)]), 1)
        self.assertEqual(tool.peak_concurrency([job("a", 5, 5), job("b", 5, 20)]), 1)
        self.assertIsNone(tool.peak_concurrency([job("a", None, None)]))

    def test_peak_spans_runs(self):
        measured = scope([run(1), run(2)], {1: [job("a", 0, 10)], 2: [job("a", 5, 15)]})
        self.assertEqual(measured["peak_concurrent_jobs"], 2)
        self.assertFalse(measured["peak_is_lower_bound"])

    def test_skipped_and_never_started_jobs_do_not_count(self):
        measured = scope([run(1)], {1: [
            job("a", 0, 10), job("skipped", 0, 60, "skipped"),
            job("queued", 0, 90, "cancelled", runner_name=None), job("stopped", 0, 20, "cancelled")]})
        self.assertEqual(measured["jobs_per_run"], 2)
        self.assertAlmostEqual(measured["job_minutes_per_day"], 30 / 7)
        self.assertEqual(measured["wall_seconds"], {"n": 1, "median": 1200, "p90": 1200})

    def test_queue_wait_is_spread_over_the_jobs(self):
        jobs = [job(f"j{wait}", wait, 60, created_at=clock(0)) for wait in range(1, 11)]
        report = build([run(1), run(2)], {1: jobs[:4], 2: jobs[4:]})
        self.assertEqual(report["windows"]["before"]["scopes"]["push"]["queue_wait_seconds"],
                         {"n": 10, "median": 330, "p90": 540})
        self.assertIn("| Job queue wait, p50 / p90 min | 5.5 / 9.0 (2/2 runs) | n/a (0/0 runs) | n/a |",
                      tool.markdown(report))

    def test_unknown_queue_waits_are_left_out_not_zero(self):
        unknown = [job("uncreated", 5, 10, created_at=None), job("unstarted", None, None, created_at=clock(0)),
                   job("negative", 5, 10, created_at=clock(6))]
        self.assertEqual(scope([run(1)], {1: [job("a", 4, 10, created_at=clock(0)), *unknown]})["queue_wait_seconds"],
                         {"n": 1, "median": 240, "p90": 240})
        self.assertEqual(scope([run(1)], {1: unknown})["queue_wait_seconds"], {"n": 0, "median": None, "p90": None})

    def test_jobs_that_got_no_runner_have_no_queue_wait_or_minutes(self):
        measured = scope([run(1)], {1: [
            job("a", 2, 10, created_at=clock(0)), job("skipped", 30, 60, "skipped", created_at=clock(0)),
            job("queued", 50, 90, "cancelled", runner_name=None, created_at=clock(0))]})
        self.assertEqual(measured["queue_wait_seconds"], {"n": 1, "median": 120, "p90": 120})
        self.assertAlmostEqual(measured["job_minutes_per_run"], 8)

    def test_job_minutes_per_run_is_a_mean_over_the_sampled_runs(self):
        jobs = {1: [job("a", 0, 10), job("b", 0, 20)], 2: [job("a", 0, 15), job("untimed", 0, None)]}
        report = build([run(1), run(2)], jobs)
        self.assertAlmostEqual(report["windows"]["before"]["scopes"]["overall"]["job_minutes_per_run"], 22.5)
        self.assertIn("| Job-minutes per run (mean) | 22.5 (2/2 runs) |", tool.markdown(report))
        # Six runs of 10 minutes, three of them read: a mean is not scaled up.
        self.assertAlmostEqual(scope([run(n, clock(n)) for n in range(6)], cap=3)["job_minutes_per_run"], 10)

    def test_cancelled_runs_are_not_failures(self):
        conclusions = ["success", "success", "failure", "timed_out", "cancelled", "cancelled", "action_required"]
        runs = [run(n, conclusion=value) for n, value in enumerate(conclusions, 1)]
        self.assertEqual(scope(runs)["failure"],
                         {"rate": 0.5, "failed": 2, "decided": 4, "cancelled": 2, "other": 1})
        self.assertIsNone(scope([run(1, conclusion="cancelled")])["failure"]["rate"])

    def test_events_are_split(self):
        runs = [run(n, event=event) for n, event in enumerate(
            ["pull_request", "pull_request", "merge_group", "push", "schedule", "workflow_dispatch"])]
        scopes = build(runs)["windows"]["before"]["scopes"]
        self.assertEqual({name: value["runs"]["total"] for name, value in scopes.items()},
                         {"overall": 6, "pull_request": 2, "merge_group": 1, "push": 1, "other": 2})

    def test_spread(self):
        self.assertEqual(tool.spread(range(1, 11)), {"n": 10, "median": 5.5, "p90": 9})
        self.assertEqual(tool.spread([]), {"n": 0, "median": None, "p90": None})


class JobDurations(unittest.TestCase):
    HEADER = ("| Job | Before median / p90 min (n) | After median / p90 min (n) | Change of the median "
              "| Before failed/decided | After failed/decided |")

    @staticmethod
    def report(before, after):
        """One push run per list of jobs; the runs of `after` start after the split."""
        runs = [run(n) for n in range(1, len(before) + 1)]
        runs += [run(100 + n, "2026-12-23T10:00:00Z") for n in range(len(after))]
        return build(runs, {**dict(enumerate(before, 1)), **dict(enumerate(after, 100))})

    def rows(self, report, event="push"):
        section = tool.markdown(report).split("\n## Job durations\n")[1].split("\n## ")[0]
        lines = section.split(f"\n### Event: {event}\n")[1].split("\n### ")[0].splitlines()
        return lines[lines.index(self.HEADER) + 2:] if self.HEADER in lines else lines

    def test_only_successful_timed_jobs_are_timed(self):
        measured = scope([run(1), run(2)], {
            1: [job("lane", 0, 40)],
            2: [job("lane", 0, 1, "failure"), job("lane", 0, 2, "cancelled"), job("lane", 0, 3, "skipped"),
                job("lane", 0, None), job("lane", 9, 5)]}, name="push")["job_durations"]
        self.assertEqual(measured, {"lane": {"seconds": {"n": 1, "median": 2400, "p90": 2400},
                                             "failed": 1, "decided": 4}})

    def test_a_run_gives_one_sample_from_its_latest_successful_attempt(self):
        first, second = job("lane", 0, 40, run_attempt=1), job("lane", 60, 90, run_attempt=2)
        failed = job("lane", 100, 101, "failure", run_attempt=3)
        for listed in ([first, second, failed], [failed, second, first]):
            measured = scope([run(1)], {1: listed}, name="push")["job_durations"]["lane"]
            self.assertEqual(measured["seconds"], {"n": 1, "median": 1800, "p90": 1800})
            self.assertEqual((measured["failed"], measured["decided"]), (1, 3))

    def test_failed_and_decided_count_every_attempt(self):
        report = self.report([[job("lane", 0, 5, "failure"), job("lane", 10, 20)], [job("lane", 0, 9, "timed_out")],
                              [job("lane", 0, 9, "cancelled"), job("never", 0, 9, "skipped")]],
                             [[job("lane", 0, 5)]])
        self.assertEqual(self.rows(report), ["| `lane` | 10.0 / 10.0 (1) | 5.0 / 5.0 (1) | -50.0% | 2/3 | 0/1 |"])

    def test_a_job_in_only_one_window_prints_n_a(self):
        report = self.report([[job("gone", 0, 20)]], [[job("new", 0, 10), job("broken", 0, 1, "failure")]])
        self.assertEqual(self.rows(report), ["| `gone` | 20.0 / 20.0 (1) | n/a | n/a | 0/1 | n/a |",
                                             "| `new` | n/a | 10.0 / 10.0 (1) | n/a | n/a | 0/1 |",
                                             "| `broken` | n/a | n/a | n/a | n/a | 1/1 |"])

    def test_rows_are_ordered_by_the_larger_median_then_name(self):
        report = self.report([[job("b", 0, 10), job("a", 0, 10), job("shrunk", 0, 40), job("grown", 0, 1)]],
                             [[job("b", 0, 10), job("a", 0, 5), job("shrunk", 0, 2), job("grown", 0, 30)]])
        self.assertEqual([row.split("`")[1] for row in self.rows(report)], ["shrunk", "grown", "a", "b"])

    def test_rows_are_capped_and_the_rest_counted(self):
        names = [f"j{n:02}" for n in range(43)]
        rows = self.rows(self.report([[job(name) for name in names]], []))
        self.assertEqual([row.split("`")[1] for row in rows if row.startswith("|")], names[:40])
        self.assertIn("3 more jobs are left out; report.json has them all.", rows)
        rows = self.rows(self.report([[job(name) for name in names[:40]]], []))
        self.assertEqual(len(rows), 40)

    def test_events_have_their_own_tables_and_names_are_escaped(self):
        report = build([run(1), run(2, event="pull_request")], {1: [job("a|b", 0, 10)], 2: [job("lane", 0, 20)]})
        self.assertEqual(self.rows(report), ["| `a\\|b` | 10.0 / 10.0 (1) | n/a | n/a | 0/1 | n/a |"])
        self.assertEqual(self.rows(report, "pull_request"), ["| `lane` | 20.0 / 20.0 (1) | n/a | n/a | 0/1 | n/a |"])
        self.assertIn("No job succeeded or failed in the runs read.", self.rows(build([])))


class Uploads(unittest.TestCase):
    def test_default_step_names(self):
        for name, expected in ((UPLOAD, True), ("Run actions/upload-artifact@0123abc", True),
                               ("Post " + UPLOAD, False), ("Run actions/upload-pages-artifact@v5", False),
                               ("Run actions/download-artifact@v8.0.2", False)):
            self.assertEqual(tool.is_upload(name, []), expected, name)

    def test_custom_names_come_from_the_workflow_and_those_it_calls(self):
        with tempfile.TemporaryDirectory() as directory:
            Path(directory, "ci.yml").write_text(
                "jobs:\n  a:\n    steps:\n"
                "      - name: Keep the ${{ matrix.kind }} proof  # why\n        if: always()\n"
                "        uses: actions/upload-artifact@v7.0.2\n        with:\n          name: not-the-step\n"
                "      - run: |\n          name: nor this\n"
                "      - uses: actions/upload-artifact@v7.0.2\n        name: 'After uses'\n"
                "      - name: Shared\n        uses: actions/upload-artifact@v7.0.2\n"
                "      - name: Shared\n        run: true\n"
                "  b:\n    uses: $/.github/workflows/called.yml\n")
            Path(directory, "called.yml").write_text(
                "jobs:\n  c:\n    steps:\n    - name: Called upload\n      uses: actions/upload-artifact@v7.0.2\n"
                "    outputs: {}\n")
            Path(directory, "unrelated.yml").write_text(
                "jobs:\n  d:\n    steps:\n      - name: Elsewhere\n        uses: actions/upload-artifact@v7.0.2\n")
            patterns, notes = tool.custom_upload_names("ci.yml", Path(directory))
            for name, expected in (("Keep the gtk proof", True), ("After uses", True), ("Called upload", True),
                                   ("Shared", False), ("Elsewhere", False), ("not-the-step", False)):
                self.assertEqual(tool.is_upload(name, patterns), expected, name)
            self.assertEqual(len(notes), 1)
            self.assertIn("Shared", notes[0])
            self.assertIn("not in this checkout", tool.custom_upload_names("gone.yml", Path(directory))[1][0])

    def test_every_upload_step_in_this_repository_is_parsed(self):
        for path in tool.WORKFLOWS.glob("*.yml"):
            text = path.read_text()
            parsed = [uses for _, uses in tool.workflow_steps(text) if uses.startswith("actions/upload-artifact@")]
            self.assertEqual(len(parsed), text.count("uses: actions/upload-artifact@"), path.name)

    def test_steps_are_summed_per_run_and_by_runner(self):
        jobs = {1: [job("a", steps=[step(end=30), step(end=10), step("Build", end=500),
                                    step(end=99, conclusion="skipped")]),
                    job("b", labels=["tuna-ci-24.04"], steps=[step(end=100)])],
                2: [job("a", labels=[], steps=[step(end=20)])],
                3: [job("a")]}
        uploads = scope([run(1), run(2), run(3)], jobs)["upload_seconds"]
        self.assertEqual((uploads["all"]["n"], uploads["all"]["median"], uploads["all"]["p90"]), (2, 80, 140))
        self.assertEqual((uploads["all"]["runs_uploading"], uploads["all"]["steps"]), (2, 4))
        self.assertEqual([uploads[kind]["median"] for kind in tool.RUNNERS], [40, 100, 20])

    def test_runner_kind(self):
        for labels, kind in ((["ubuntu-24.04"], "hosted"), (["tuna-ci-26.04"], "self-hosted"),
                             (["self-hosted", "ubuntu-24.04"], "self-hosted"), ([], "unknown")):
            self.assertEqual(tool.runner_kind({"labels": labels}), kind)

    def test_slowest_table(self):
        jobs = {n: [job(f"job{n}", steps=[step(end=n)])] for n in range(1, 13)}
        jobs[13] = [job("job12", steps=[step(end=200, number=9)])]
        rows = build([run(n) for n in range(1, 14)], jobs)["windows"]["before"]["slowest_uploads"]
        self.assertEqual(len(rows), 10)
        self.assertEqual(rows[0], {"job": "job12", "step": UPLOAD, "uploads": 2, "max_seconds": 200,
                                   "median_seconds": 106, "slowest_run_id": 13, "slowest_step_number": 9})
        self.assertEqual([row["job"] for row in rows[1:3]], ["job11", "job10"])


class MissingData(unittest.TestCase):
    def test_untimed_jobs_are_missing_not_zero(self):
        measured = scope([run(1)], {1: [job("a", 0, None), job("b", None, None)]})
        self.assertIsNone(measured["job_minutes_per_day"])
        self.assertIsNone(measured["job_minutes_per_run"])
        self.assertIsNone(measured["peak_concurrent_jobs"])
        self.assertIsNone(measured["wall_seconds"]["median"])
        self.assertEqual((measured["jobs_per_run"], measured["untimed_jobs"]), (2, 2))

    def test_a_partly_timed_run_has_no_wall_or_upload_sum(self):
        measured = scope([run(1)], {1: [job("a", steps=[step(), step(end=None)]), job("b", 0, None)]})
        self.assertIsNone(measured["wall_seconds"]["median"])
        self.assertIsNone(measured["upload_seconds"]["all"]["median"])
        self.assertEqual(measured["upload_seconds"]["all"]["untimed_steps"], 1)
        self.assertTrue(measured["peak_is_lower_bound"])

    def test_unreadable_and_unfinished_runs_are_reported(self):
        report = build([run(1), run(2), run(3, status="in_progress", conclusion=None)], {2: None})
        window = report["windows"]["before"]
        self.assertEqual(window["unreadable_runs"], 1)
        self.assertEqual(window["scopes"]["overall"]["runs"],
                         {"listed": 3, "unfinished": 1, "total": 2, "sampled": 1, "rerun": 0})
        self.assertAlmostEqual(window["scopes"]["overall"]["job_minutes_per_day"], 20 / 7)

    def test_other_api_errors_stop_the_measurement(self):
        def refuse(path):
            raise urllib.error.HTTPError(path, 403, "rate limited", None, io.BytesIO())
        with self.assertRaises(urllib.error.HTTPError):
            tool.list_jobs(refuse, 1)

    def test_an_empty_window_prints_n_a(self):
        text = tool.markdown(build([]))
        for label in ("Job-minutes per day", "Job-minutes per run (mean)", "Jobs per run (mean)",
                      "Peak concurrent job slots", "Job queue wait, p50 / p90 min",
                      "Wall critical path, median / p90 min"):
            self.assertIn(f"| {label} | n/a (0/0 runs) | n/a (0/0 runs) | n/a |", text)
        self.assertIn("| Failure rate | n/a, 0 of 0 decided", text)
        self.assertIn("No timed upload step", text)


class MergeQueueAndSteps(unittest.TestCase):
    """Merge-group job tables, per-job queue wait and the steps of `check` (#3231)."""

    @staticmethod
    def section(report, title, event=None):
        text = tool.markdown(report).split(f"\n## {title}\n")[1].split("\n## ")[0]
        return text if event is None else text.split(f"\n### {event}\n")[1].split("\n### ")[0]

    def test_merge_group_jobs_have_their_own_table(self):
        report = build([run(1, event="merge_group"), run(2, event="pull_request")],
                       {1: [job("check", 0, 12)], 2: [job("lane", 0, 20)]})
        self.assertEqual(tool.JOB_SCOPES, ("push", "pull_request", "merge_group"))
        self.assertIn("| `check` | 12.0 / 12.0 (1) | n/a | n/a | 0/1 | n/a |",
                      self.section(report, "Job durations", "Event: merge_group"))
        self.assertNotIn("`check`", self.section(report, "Job durations", "Event: pull_request"))
        self.assertIn("12.0 / 12.0 (1)", tool.markdown(report))
        self.assertEqual(list(scope([run(1, event="merge_group")], {1: [job("check", 0, 12)]},
                                    name="merge_group")["job_durations"]), ["check"])

    def test_job_queue_wait_is_kept_by_job_name_and_leaves_job_durations_alone(self):
        waited = [job("a", 2, 10, created_at=clock(0)), job("a", 5, 10, created_at=clock(0)),
                  job("b", 1, 10, created_at=clock(0)), job("b", None, None), job("c", 3, 10)]
        measured = scope([run(1, event="merge_group")], {1: waited}, name="merge_group")
        self.assertEqual(measured["job_queue_wait"], {
            "a": {"n": 2, "median": 210, "p90": 300},
            "b": {"n": 1, "median": 60, "p90": 60},
            "c": {"n": 1, "median": 0, "p90": 0}})
        self.assertEqual(set(measured["job_durations"]["a"]), {"seconds", "failed", "decided"})
        self.assertEqual(scope([run(1)], {1: []})["job_queue_wait"], {})

    def test_queue_wait_table_covers_pull_request_and_merge_group(self):
        report = build(
            [run(1, event="pull_request"), run(2, event="merge_group"),
             run(3, "2026-12-23T10:00:00Z", event="merge_group")],
            {1: [job("check", 3, 10, created_at=clock(0))], 2: [job("check", 6, 20, created_at=clock(0)),
                                                                job("fast", 1, 2, created_at=clock(0))],
             3: [job("check", 2, 9, created_at=clock(0))]})
        text = self.section(report, "Job queue wait")
        self.assertIn("| Job | Before p50 / p90 min (n) | After p50 / p90 min (n) | Change of the p50 |", text)
        self.assertNotIn("Event: push", text)
        self.assertIn("| `check` | 3.0 / 3.0 (1) | n/a | n/a |", self.section(report, "Job queue wait", "Event: pull_request"))
        rows = self.section(report, "Job queue wait", "Event: merge_group").splitlines()
        self.assertEqual([row for row in rows if row.startswith("| `")],
                         ["| `check` | 6.0 / 6.0 (1) | 2.0 / 2.0 (1) | -66.7% |",
                          "| `fast` | 1.0 / 1.0 (1) | n/a | n/a |"])

    def test_check_steps_come_from_the_latest_successful_attempt_of_each_run(self):
        first = job("check", 0, 10, run_attempt=1, steps=[step("Build", 0, 50, number=1)])
        second = job("check", 20, 30, run_attempt=2, steps=[
            step("Build", 0, 20, number=1), step("Test", 0, 40, number=2), step("Test", 0, 10, number=3),
            step("Skipped", None, None, "skipped", number=4), step("Untimed", 0, None, number=5),
            step("Cancelled", None, None, "cancelled", number=6)])
        failed = job("check", 40, 41, "failure", run_attempt=3, steps=[step("Build", 0, 1, "failure")])
        other = job("lane", 0, 5, steps=[step("Lane only", 0, 9)])
        for listed in ([first, second, failed, other], [other, failed, second, first]):
            measured = scope([run(1, event="merge_group")], {1: listed}, name="merge_group")["check_step_seconds"]
            self.assertEqual(measured, {"Build": {"n": 1, "median": 20, "p90": 20},
                                        "Test": {"n": 1, "median": 50, "p90": 50}})
        self.assertEqual(scope([run(1)], {1: [failed]})["check_step_seconds"], {})

    def test_check_steps_are_split_by_event_and_spread_over_runs(self):
        runs = [run(1, event="pull_request"), run(2, event="pull_request"), run(3, event="merge_group")]
        jobs = {n: [job("check", 0, 10, steps=[step("Build", 0, seconds)])]
                for n, seconds in ((1, 10), (2, 30), (3, 60))}
        report = build(runs, jobs)
        window = report["windows"]["before"]["scopes"]
        self.assertEqual(window["overall"]["check_step_seconds"]["Build"], {"n": 3, "median": 30, "p90": 60})
        self.assertEqual(window["pull_request"]["check_step_seconds"]["Build"], {"n": 2, "median": 20, "p90": 30})
        self.assertEqual(window["merge_group"]["check_step_seconds"]["Build"], {"n": 1, "median": 60, "p90": 60})
        self.assertEqual(window["push"]["check_step_seconds"], {})

    def test_step_table_is_sorted_slowest_first_and_placed_before_the_definitions(self):
        runs = [run(1, event="merge_group"), run(2, "2026-12-23T10:00:00Z", event="merge_group")]
        jobs = {1: [job("check", 0, 10, steps=[step("Fast", 0, 5), step("Grown", 0, 10), step("a|b", 0, 40)])],
                2: [job("check", 0, 10, steps=[step("Fast", 0, 5), step("Grown", 0, 90), step("New", 0, 20)])]}
        text = tool.markdown(build(runs, jobs))
        titles = re.findall(r"^## (.*)$", text, re.M)
        last_upload = max(at for at, title in enumerate(titles) if "slowest upload steps" in title)
        self.assertEqual(titles[last_upload + 1:last_upload + 3], ["Step durations for check", "Definitions"])
        rows = self.section(build(runs, jobs), "Step durations for check", "Event: merge_group").splitlines()
        self.assertIn("| Step | Before median / p90 s (n) | After median / p90 s (n) | Change of the median |", rows)
        self.assertEqual([row for row in rows if row.startswith("| `")], [
            "| `Grown` | 10.0 / 10.0 (1) | 90.0 / 90.0 (1) | +800.0% |",
            "| `a\\|b` | 40.0 / 40.0 (1) | n/a | n/a |",
            "| `New` | n/a | 20.0 / 20.0 (1) | n/a |",
            "| `Fast` | 5.0 / 5.0 (1) | 5.0 / 5.0 (1) | +0.0% |"])
        empty = self.section(build([run(1)]), "Step durations for check", "Event: pull_request")
        self.assertIn("No successful `check` job in the runs read.", empty)


class Output(unittest.TestCase):
    def test_names_cannot_break_out_of_the_table(self):
        self.assertEqual(tool.code("a|b`@x`\nc"), "`a\\|b'@x' c`")

    def test_main_writes_both_reports_and_prints_the_markdown(self):
        with tempfile.TemporaryDirectory() as directory:
            out, printed = Path(directory, "new", "out"), io.StringIO()
            with contextlib.redirect_stdout(printed):
                tool.main(["--repo", "o/r", "--out", str(out)], get=API([run(1)]), now=at(DONE))
            self.assertEqual((out / "report.md").read_text(encoding="utf-8"), printed.getvalue())
            report = json.loads((out / "report.json").read_text())
        self.assertEqual((report["split"], report["days"], report["workflow"]), (SPLIT, 7, "ci.yml"))
        self.assertIn("not a dependency-graph calculation", printed.getvalue())

    def test_bad_arguments_are_refused(self):
        for extra in (["--split", "yesterday"], ["--split", "2026-12-22T05:22:51"], ["--days", "0"],
                      ["--repo", "o/r/../x"], ["--workflow", "../ci.yml"]):
            with self.subTest(extra), contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                tool.arguments(["--repo", "o/r", "--out", "x", *extra])


class Workflow(unittest.TestCase):
    """Reads the text: only the standard library is available."""
    TEXT = (tool.WORKFLOWS / "ci-evidence-measure.yml").read_text(encoding="utf-8")

    def test_the_issue_input_offers_only_the_three_issues(self):
        block = re.search(r"^      issue:\n((?: {8}.*\n)+)", self.TEXT, re.M)
        self.assertIsNotNone(block, "no issue input")
        lines = [line.strip() for line in block[1].splitlines()]
        self.assertIn("type: choice", lines)
        self.assertIn("default: '2103'", lines)
        self.assertEqual(lines[lines.index("options:") + 1:], ["- '2103'", "- '2144'", "- '2057'"])

    def test_the_post_job_takes_the_issue_through_env(self):
        post = self.TEXT.split("\n  post:\n")[1]
        self.assertIn("          ISSUE: ${{ inputs.issue }}\n", post)
        self.assertEqual(self.TEXT.count("inputs.issue"), 1)
        script = post.split("        run: ")[1]
        self.assertIn('gh issue comment "$ISSUE" ', script)
        self.assertNotIn("${{", script)
        self.assertNotRegex(post, r"2103|2144|2057")


if __name__ == "__main__":
    unittest.main()
