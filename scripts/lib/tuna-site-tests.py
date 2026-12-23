#!/usr/bin/env python3
"""Self-test for scripts/tuna-site (docs/site.md): artifact selection and
extraction, the data each section reads, and a build that degrades to
"No current capture" for every missing artifact instead of failing."""
import datetime
import importlib.machinery
import importlib.util
import json
import tempfile
import unittest
import urllib.error
import zipfile
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts/tuna-site"
_loader = importlib.machinery.SourceFileLoader("tuna_site", str(SCRIPT))
_spec = importlib.util.spec_from_loader(_loader.name, _loader)
S = importlib.util.module_from_spec(_spec)
_loader.exec_module(S)

try:
    import PIL  # noqa: F401
    HAVE_PIL = True
except ImportError:
    HAVE_PIL = False

LEDGER = """# Parity ledger

| ID | GNOME 51 behavior | Tuna Desktop status | Tests | Evidence / notes | Deviation and owner |
|---|---|---|---|---|---|
| P-OV-01 | Super opens the overview | pass | proof:G-OV-OPEN | x | — |
| P-OV-02 | Workspace strip | partial | proof:G-WS | x | — |
| P-WM-06 | Popovers | pass (nested) | proof:G-APP-POPOVER | x | — |
| P-ZZ-01 | Something new | untested | | x | — |
| not a row | x | pass | | | |

## Tests column

| Kind | Meaning |
|---|---|
| P-OV-09 | in another table, ignored |
"""

PARITY = """# Pixel parity

## Where Tuna Desktop stands

| Element | First measured | Now |
| --- | --- | --- |
| Top bar | 35.2% | 0.7% |

| State | Before | Now |
| --- | --- | --- |
| Alt+Tab switcher | 48.9% | 0.5% |

## Elsewhere

| A | B |
| --- | --- |
| x | y |
"""


def sample(t, opacity, rect=None, progress=None):
    side = {"t_ms": t, "opacity": opacity}
    if rect is not None:
        side["rect"] = rect
    if progress is not None:
        side["progress"] = progress
    return side


COMPARISON = {
    "gnome": {"gnome_shell": "51.1", "image": ["image", "x", "gnome-shell-51.1", "mutter-51.1"]},
    "tolerance": {"opacity": 0.01, "rect": 0.01, "progress": 0.01},
    "failures": [],
    "families": {
        "map": {"class": "transform", "samples": [
            {"t_ms": 0, "gnome": sample(0, 0.0, [0.5, 0.9, 0.0, 0.1]), "tuna": sample(0, 0.0, [0.5, 0.9, 0.0, 0.1]),
             "delta": {}},
            {"t_ms": 50, "gnome": sample(50, 0.9, [0.0, 0.0, 1.0, 1.0]), "tuna": sample(50, 0.905, [0.0, 0.0, 1.0, 1.0]),
             "delta": {"opacity": [0.005], "rect": [0, 0, 0, 0]}}]},
        "maximize": {"class": "size", "samples": [
            {"t_ms": 0, "gnome": sample(0, 1.0, progress=0.0), "tuna": sample(0, 1.0, progress=0.0), "delta": {}},
            {"t_ms": 250, "gnome": sample(250, 1.0, progress=1.0), "tuna": sample(250, 1.0, progress=0.98),
             "delta": {"progress": [0.02]}}]},
        "off-map": {"class": "instant", "samples": [], "instant": True},
    },
}


def write_zip(path, members):
    with zipfile.ZipFile(path, "w") as zf:
        for name, data in members.items():
            zf.writestr(name, data)


def main_run(run_id, event="push", **fields):
    """A run of o/r's own main, as the runs API describes one."""
    return {"id": run_id, "event": event, "head_branch": "main",
            "head_repository": {"full_name": "o/r"}, **fields}


class Fetch(unittest.TestCase):
    def fake_api(self, runs, artifacts):
        calls = []

        def get(path):
            calls.append(path)
            query = parse_qs(urlsplit(path).query)
            size, page = int(query["per_page"][0]), int(query.get("page", ["1"])[0])
            self.assertLessEqual(size, 100, "the API's largest page")

            def one_page(rows):
                return rows[(page - 1) * size:page * size]
            if "/workflows/" in path:
                # A search by creation date serves its first 1000 runs only.
                # A run without created_at is a new one.
                since, _, until = query["created"][0].removeprefix(">=").partition("..")
                return {"workflow_runs": one_page([
                    run for run in runs
                    if since <= run.get("created_at", "9999")[:10] <= (until or "9999")][:1000])}
            run_id = int(path.split("/runs/")[1].split("/")[0])
            return {"artifacts": one_page(artifacts.get(run_id, []))}
        return get, calls

    def test_newest_run_with_an_unexpired_artifact_wins(self):
        runs = [main_run(3), main_run(2, "schedule"), main_run(1, "workflow_dispatch")]
        artifacts = {3: [], 2: [{"id": 20, "name": "gtk-shell", "expired": True}],
                     1: [{"id": 10, "name": "gtk-shell", "expired": False}]}
        get, calls = self.fake_api(runs, artifacts)
        run, artifact = S.newest_artifact(get, "o/r", "ci.yml", "gtk-shell")
        self.assertEqual((run["id"], artifact["id"]), (1, 10))
        self.assertIn("branch=main&status=success", calls[0])

    def test_skipped_nightlies_do_not_hide_a_retained_artifact(self):
        # A nightly that ci.yml skips, and a light push, succeed without
        # artifacts; overview-demo is kept 90 days, so the run holding it may
        # be behind more than one page of them.
        for newer in (90, 99, 100, 250):
            with self.subTest(newer=newer):
                runs = [main_run(n, "schedule" if n % 9 == 0 else "push") for n in range(newer + 1, 0, -1)]
                get, _ = self.fake_api(runs, {1: [{"id": 10, "name": "overview-demo", "expired": False}]})
                run, _ = S.newest_artifact(get, "o/r", "ci.yml", "overview-demo")
                self.assertEqual(run and run["id"], 1)

    def test_the_search_stops_at_the_artifact_and_at_the_end_of_history(self):
        runs = [main_run(n) for n in range(250, 0, -1)]
        get, calls = self.fake_api(runs, {250: [{"id": 10, "name": "gtk-shell", "expired": False}]})
        self.assertEqual(S.newest_artifact(get, "o/r", "ci.yml", "gtk-shell")[0]["id"], 250)
        self.assertEqual(len(calls), 2, "the newest run holds it: one page of runs, one of artifacts")
        get, calls = self.fake_api(runs, {})
        self.assertEqual(S.newest_artifact(get, "o/r", "ci.yml", "gtk-shell"), (None, None))
        self.assertEqual(sum("/workflows/" in c for c in calls), 3 + self.OLDER_WINDOWS)

    # Searches a missing artifact adds to the one for the newest runs.
    OLDER_WINDOWS = 17
    TODAY = datetime.date(2026, 12, 22)

    def test_only_runs_that_can_still_hold_an_artifact_are_listed(self):
        # 90 days of retention, counted from a re-run up to 30 days later.
        get, calls = self.fake_api([], {})
        S.newest_artifact(get, "o/r", "ci.yml", "gtk-shell", S.run_windows(self.TODAY))
        created = [parse_qs(urlsplit(c).query)["created"][0] for c in calls]
        self.assertEqual(len(created), 1 + self.OLDER_WINDOWS)
        # The newest is open: a run created while fetch runs still counts.
        self.assertEqual(created[0], ">=2026-12-16")
        # Every day back to the oldest is in exactly one search.
        newer = datetime.date(2026, 12, 16)
        for window in created[1:]:
            since, until = map(datetime.date.fromisoformat, window.split(".."))
            self.assertEqual(until, newer - datetime.timedelta(days=1))
            self.assertLessEqual(since, until)
            newer = since
        self.assertEqual(newer, datetime.date(2026, 8, 24))

    def history(self, per_day):
        """PER_DAY runs on each of the 121 days a run can hold an artifact, newest first."""
        days = [self.TODAY - datetime.timedelta(days=n) for n in range(121)]
        return [main_run(len(days) * per_day - n, created_at=f"{days[n // per_day]}T12:00:00Z")
                for n in range(len(days) * per_day)]

    def test_an_artifact_behind_more_runs_than_one_search_serves_is_found(self):
        runs = self.history(12)
        self.assertGreater(len(runs), 1000)
        for holder in (1, len(runs) - 1000):
            with self.subTest(holder=holder):
                get, _ = self.fake_api(runs, {holder: [{"id": 10, "name": "overview-demo", "expired": False}]})
                run, _ = S.newest_artifact(get, "o/r", "ci.yml", "overview-demo", S.run_windows(self.TODAY))
                self.assertEqual(run and run["id"], holder)

    def test_a_missing_artifact_does_not_spend_the_requests_of_a_newer_one(self):
        # Other workflows share GITHUB_TOKEN's quota, so it can run out before
        # the search is capped. What newer runs hold is fetched first.
        runs = self.history(12)
        get, calls = self.fake_api(runs, {len(runs) - 200: [{"id": 10, "name": "overview-demo", "expired": False}]})

        def spend():
            if len(calls) >= 500:
                raise urllib.error.URLError("rate limit exceeded")

        def limited(path):
            spend()
            return get(path)

        def fetch_zip(_artifact, path):
            spend()
            write_zip(path, {"assertions.txt": "x"})
        with tempfile.TemporaryDirectory() as tmp:
            sources = S.fetch(Path(tmp), "o/r", None, get=limited, fetch_zip=fetch_zip, today=self.TODAY)
        self.assertEqual(sources["overview-demo"].get("run_id"), len(runs) - 200)
        self.assertEqual(set(sources), set(S.ARTIFACTS))
        self.assertIn("rate limit", sources["gtk-shell"]["missing"])

    def fetch_history(self, artifacts):
        """fetch() over 12 successful runs a day; ARTIFACTS maps a run to the names it still holds."""
        runs = self.history(12)
        get, calls = self.fake_api(runs, {
            run_id: [{"id": run_id * 10 + n, "name": name, "expired": False} for n, name in enumerate(names)]
            for run_id, names in artifacts.items()})
        with tempfile.TemporaryDirectory() as tmp:
            sources = S.fetch(Path(tmp), "o/r", None, get=get, today=self.TODAY,
                              fetch_zip=lambda _artifact, path: write_zip(path, {"assertions.txt": "x"}))
            self.assertEqual(json.loads((Path(tmp) / "sources.json").read_text()), sources)
        self.assertEqual(set(sources), set(S.ARTIFACTS))
        return sources, calls

    NEWEST = 121 * 12

    def test_a_missing_artifact_spends_a_bounded_number_of_requests(self):
        # Listing the whole history would take a request per run: more than the
        # 1000 an hour GITHUB_TOKEN allows, so the search is capped.
        names = {name for _, name, _ in S.ARTIFACTS.values()}
        sources, calls = self.fetch_history({self.NEWEST: sorted(names - {"overview-demo"})})
        self.assertLess(len(calls), 400)
        self.assertEqual({key for key, record in sources.items() if "missing" in record}, {"overview-demo"})
        record = sources["overview-demo"]
        self.assertIs(record["capped"], True)
        self.assertIn(f"stopped after {S.MAX_SEARCH_REQUESTS} API requests", record["missing"])
        self.assertIsNone(S.source_of(sources, "overview-demo"))

    def test_every_artifact_missing_stays_under_the_rate_limit(self):
        sources, calls = self.fetch_history({})
        self.assertLess(len(calls), 700)
        self.assertTrue(all(record["capped"] for record in sources.values()))

    def test_an_artifact_behind_many_light_runs_is_found_beside_a_missing_one(self):
        # Three weeks of light pushes and skipped nightlies, with gtk-shell
        # missing everywhere and listed first.
        holder = self.NEWEST - 250
        sources, _ = self.fetch_history({holder: ["overview-demo"]})
        self.assertEqual(sources["overview-demo"].get("run_id"), holder)
        self.assertNotIn("capped", sources["overview-demo"])
        self.assertIs(sources["gtk-shell"]["capped"], True)

    def test_one_workflows_missing_artifact_does_not_spend_anothers_requests(self):
        # ci.yml's runs exhaust its search in the first week; the performance
        # artifact, searched last, is still found.
        get, _ = self.fake_api([main_run(n) for n in range(500, 0, -1)],
                               {400: [{"id": 1, "name": "marlin-performance", "expired": False}]})
        with tempfile.TemporaryDirectory() as tmp:
            sources = S.fetch(Path(tmp), "o/r", None, get=get,
                              fetch_zip=lambda _artifact, path: write_zip(path, {"perf-gate.json": "{}"}))
        self.assertIs(sources["gtk-shell"]["capped"], True)
        self.assertEqual(sources["marlin-performance"].get("run_id"), 400)

    def test_a_search_of_the_whole_history_is_not_recorded_as_capped(self):
        get, _ = self.fake_api([main_run(1)], {})
        with tempfile.TemporaryDirectory() as tmp:
            sources = S.fetch(Path(tmp), "o/r", None, get=get)
        self.assertEqual(sources["gtk-shell"]["missing"], "no successful main run still holds it")
        self.assertNotIn("capped", sources["gtk-shell"])

    def test_an_artifact_behind_a_page_of_the_runs_others_is_found(self):
        listed = [{"id": n, "name": f"other-{n}", "expired": False} for n in range(100)]
        get, _ = self.fake_api([main_run(1)], {1: listed + [{"id": 200, "name": "gtk-shell", "expired": False}]})
        self.assertEqual(S.newest_artifact(get, "o/r", "ci.yml", "gtk-shell")[1]["id"], 200)

    def test_missing_artifacts_do_not_list_the_same_runs_again(self):
        # Within the cap, a search for a missing artifact reads every
        # retained run, once per workflow.
        get, calls = self.fake_api([main_run(n) for n in range(150, 0, -1)], {})
        with tempfile.TemporaryDirectory() as tmp:
            S.fetch(Path(tmp), "o/r", None, get=get)
        workflows = {workflow for workflow, _, _ in S.ARTIFACTS.values()}
        self.assertEqual(len(calls), (150 + 2 + self.OLDER_WINDOWS) * len(workflows))

    def test_no_run_holds_it(self):
        get, _ = self.fake_api([main_run(1)], {1: [{"id": 5, "name": "other", "expired": False}]})
        self.assertEqual(S.newest_artifact(get, "o/r", "ci.yml", "gtk-shell"), (None, None))

    def test_only_this_repositorys_own_main_runs_count(self):
        # branch=main matches the head branch by name: a fork pull request
        # from a branch called main is listed too, with the fork's artifacts.
        held = {"name": "gtk-shell", "expired": False}
        others = [
            main_run(9, "pull_request", head_repository={"full_name": "fork/r"}),
            main_run(8, head_repository={"full_name": "fork/r"}),
            main_run(7, "pull_request"),
            main_run(6, head_repository=None),
            main_run(5, head_branch="gh-readonly-queue/main/pr-1"),
            {"id": 4},
        ]
        artifacts = {run["id"]: [{"id": run["id"] * 10, **held}] for run in others}
        get, calls = self.fake_api(others, artifacts)
        self.assertEqual(S.newest_artifact(get, "o/r", "ci.yml", "gtk-shell"), (None, None))
        self.assertFalse([c for c in calls if "/artifacts" in c],
                         "no artifact of another repository's run is even listed")
        artifacts[1] = [{"id": 10, **held}]
        get, _ = self.fake_api(others + [main_run(1)], artifacts)
        run, artifact = S.newest_artifact(get, "o/r", "ci.yml", "gtk-shell")
        self.assertEqual((run["id"], artifact["id"]), (1, 10))
        # GitHub compares repository names without case.
        get, _ = self.fake_api([main_run(1)], artifacts)
        self.assertEqual(S.newest_artifact(get, "O/R", "ci.yml", "gtk-shell")[0]["id"], 1)

    def test_extract_keeps_listed_members_and_refuses_escapes(self):
        with tempfile.TemporaryDirectory() as tmp:
            archive = Path(tmp) / "a.zip"
            write_zip(archive, {"motion-pairing/comparison.json": "{}", "motion-pairing/big.png": "x",
                                "../evil.json": "x", "/abs.json": "x"})
            dest = Path(tmp) / "out"
            kept = S.extract_members(archive, ("motion-pairing/comparison.json", "*.json"), dest)
            self.assertEqual(kept, ["motion-pairing/comparison.json"])
            self.assertFalse((Path(tmp) / "evil.json").exists())
            self.assertFalse((dest / "motion-pairing/big.png").exists())

    def test_fetch_records_runs_and_missing_artifacts_without_raising(self):
        runs = [main_run(7, run_number=70, html_url="https://x/7",
                         head_sha="abc1234def", created_at="2026-11-27T08:49:10Z")]
        artifacts = {7: [{"id": 99, "name": "gtk-shell", "expired": False}]}
        get, _ = self.fake_api(runs, artifacts)

        def fetch_zip(artifact, path):
            self.assertEqual(artifact["id"], 99)
            write_zip(path, {"motion-pairing/comparison.json": json.dumps(COMPARISON)})

        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            sources = S.fetch(out, "o/r", None, get=get, fetch_zip=fetch_zip)
            self.assertEqual(set(sources), set(S.ARTIFACTS))
            self.assertEqual(sources["gtk-shell"]["run_id"], 7)
            self.assertEqual(sources["gtk-shell"]["members"], ["motion-pairing/comparison.json"])
            self.assertIn("missing", sources["marlin-performance"])
            self.assertEqual(json.loads((out / "sources.json").read_text()), sources)

    def test_fetch_survives_a_bad_zip(self):
        get, _ = self.fake_api([main_run(1)], {1: [{"id": 2, "name": n, "expired": False}
                                                 for _, n, _ in S.ARTIFACTS.values()]})
        with tempfile.TemporaryDirectory() as tmp:
            sources = S.fetch(Path(tmp), "o/r", None, get=get,
                              fetch_zip=lambda artifact, path: Path(path).write_text("not a zip"))
            self.assertTrue(all("fetch failed" in s["missing"] for s in sources.values()))


class Parsing(unittest.TestCase):
    def test_ledger_rows_and_counts(self):
        rows = S.ledger_rows(LEDGER)
        self.assertEqual([r["id"] for r in rows], ["P-OV-01", "P-OV-02", "P-WM-06", "P-ZZ-01"])
        self.assertEqual(rows[0]["line"], 5)
        areas, totals = S.ledger_summary(rows)
        self.assertEqual([a for a, _ in areas], ["OV", "WM", "ZZ"])
        self.assertEqual(dict(areas)["OV"], {"pass": 1, "partial": 1})
        self.assertEqual(totals, {"pass": 1, "partial": 1, "pass (nested)": 1, "untested": 1})

    def test_missing_ledger_is_empty(self):
        self.assertEqual(S.ledger_rows(""), [])
        self.assertEqual(S.ledger_summary([]), ([], {}))

    def test_parity_measurements_come_from_their_section_only(self):
        tables = S.parity_measurements(PARITY)
        self.assertEqual([h[0] for h, _ in tables], ["Element", "State"])
        self.assertEqual(tables[0][1][0][1], ["Top bar", "35.2%", "0.7%"])

    def test_perf_results(self):
        self.assertIsNone(S.perf_results(None))
        self.assertIsNone(S.perf_results({"results": "nope"}))
        self.assertIsNone(S.perf_results({"results": []}))
        gate = {"results": [{"metric": "cpu.idle.total.mean", "gnome": 1.0, "tuna": 0.5},
                            {"metric": "frame_pacing.interval_ms.p95", "gnome": None, "tuna": 13.3},
                            {"bogus": True}]}
        results = S.perf_results(gate)
        self.assertEqual(sorted(results), ["cpu.idle.total.mean", "frame_pacing.interval_ms.p95"])

    def test_motion_summary(self):
        self.assertIsNone(S.motion_summary(None))
        self.assertIsNone(S.motion_summary({"families": []}))
        summary = S.motion_summary(COMPARISON)
        families = {f["name"]: f for f in summary["families"]}
        self.assertEqual(families["map"]["metric"], "scale")
        self.assertEqual(families["map"]["points"][1], (50, 1.0, 1.0))
        self.assertTrue(families["map"]["within"])
        self.assertIsNotNone(families["map"]["replay"])
        self.assertEqual(families["maximize"]["metric"], "progress")
        self.assertFalse(families["maximize"]["within"])  # 0.02 > 0.01
        self.assertIsNone(families["maximize"]["replay"])
        self.assertTrue(families["off-map"]["instant"])
        self.assertEqual(S.motion_group("reduced-map"), "Reduced motion")
        self.assertEqual(S.motion_group("off-map"), "Animations off")
        self.assertEqual(S.motion_group("map"), "Default motion")

    def test_sources(self):
        with tempfile.TemporaryDirectory() as tmp:
            self.assertEqual(S.load_sources(tmp), {})
            (Path(tmp) / "sources.json").write_text("[not json")
            self.assertEqual(S.load_sources(tmp), {})
            (Path(tmp) / "sources.json").write_text(json.dumps({
                "a": {"run_id": 1, "run_url": "u", "workflow": "ci.yml"}, "b": {"missing": "gone"}}))
            sources = S.load_sources(tmp)
            self.assertEqual(S.source_of(sources, "a")["run_id"], 1)
            self.assertIsNone(S.source_of(sources, "b"))
            self.assertIsNone(S.source_of(sources, "c"))

    def test_pairs_need_both_sides(self):
        with tempfile.TemporaryDirectory() as tmp:
            pair = S.PAIRS[0]
            self.assertIsNone(S.pair_paths(tmp, pair))
            (Path(tmp) / pair[3][0] / pair[3][1]).parent.mkdir(parents=True)
            (Path(tmp) / pair[3][0] / pair[3][1]).write_bytes(b"x")
            self.assertIsNone(S.pair_paths(tmp, pair))
            (Path(tmp) / pair[4][0] / pair[4][1]).parent.mkdir(parents=True, exist_ok=True)
            (Path(tmp) / pair[4][0] / pair[4][1]).write_bytes(b"x")
            self.assertIsNotNone(S.pair_paths(tmp, pair))

    def test_charts(self):
        self.assertEqual(S.svg_line_chart([], label="x", y_label="y"), "")
        chart = S.svg_line_chart([(0, 0.0, 0.0), (10, 1.0, None)], label="a <b>", y_label="opacity")
        self.assertIn("a &lt;b&gt;", chart)
        self.assertEqual(chart.count("<circle"), 1)
        self.assertEqual(S.svg_bar_chart([("x", None, None)], label="l", unit="u"), "")
        bars = S.svg_bar_chart([("CPU", None, 2.0)], label="l", unit="%")
        self.assertIn("GNOME 51: not measured", bars)
        self.assertEqual(bars.count("<rect"), 1)
        self.assertEqual(S.svg_ratio_chart([("x", None, None)]), "")
        ratio = S.svg_ratio_chart([("CPU", 8.37, 0.33), ("Memory", 1.01, None)])
        self.assertEqual(ratio.count('class="then"'), 2)
        self.assertEqual(ratio.count('class="now"'), 1)
        self.assertIn("8.37×", ratio)

    def test_hero_cpu_clause_follows_the_measurement(self):
        self.assertEqual(S.perf_clause(None), "")
        lower = S.perf_clause({"cpu.whole.total.p50": {"gnome": 15.0, "tuna": 5.0}})
        self.assertIn("5.0% of a core where GNOME used 15.0%", lower)
        higher = S.perf_clause({"cpu.whole.total.p50": {"gnome": 15.0, "tuna": 30.0}})
        self.assertIn("still used more CPU than GNOME", higher)

    def test_architecture_diagram_is_accessible(self):
        gnome, tuna = S.svg_architecture()
        for svg, ident in ((gnome, "arch-gnome"), (tuna, "arch-tuna")):
            self.assertIn(f'aria-labelledby="{ident}-t {ident}-d"', svg)
            self.assertIn(f'<title id="{ident}-t">', svg)
            self.assertIn(f'<desc id="{ident}-d">', svg)
        self.assertIn("tuna-shell-gtk", tuna)
        self.assertIn("A compositor crash still ends the session.", tuna)


class Build(unittest.TestCase):
    def test_empty_data_degrades_every_section(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "_site"
            ctx = S.build(Path(tmp) / "no-data", out, built="test")
            page = (out / "index.html").read_text()
            self.assertIn("slop copy", page)
            for ident in ("different", "crash", "architecture", "tiling", "side-by-side", "motion", "benchmarks",
                          "compare", "ledger", "verified", "sources"):
                self.assertIn(f'id="{ident}"', page)
            # Committed media and the October baseline need no artifact.
            self.assertIn("media/shell-crash.webm", page)
            self.assertTrue((out / "media/shell-crash.webm").is_file())
            self.assertIn("media/scroll-tiling.webm", page)
            self.assertIn("8.37×", page)
            self.assertTrue(all(not p.get("metrics") for p in ctx["pairs"]))
            self.assertIn("No current capture: gtk-shell from ci.yml", page)
            self.assertIn("No current capture: marlin-performance from performance-baseline.yml", page)
            self.assertIn("No current capture: native-gnome51-reference", page)
            self.assertTrue((out / "style.css").is_file() and (out / "site.js").is_file())
            # The committed ledger still renders.
            self.assertGreater(len(ctx["ledger_rows"]), 0)

    def test_perf_and_motion_render_with_one_sided_metric(self):
        with tempfile.TemporaryDirectory() as tmp:
            data = Path(tmp) / "data"
            (data / "gtk-shell/motion-pairing").mkdir(parents=True)
            (data / "gtk-shell/motion-pairing/comparison.json").write_text(json.dumps(COMPARISON))
            (data / "marlin-performance").mkdir(parents=True)
            (data / "marlin-performance/perf-gate.json").write_text(json.dumps({"results": [
                {"metric": "cpu.overview.total.mean", "gnome": 33.0, "tuna": 25.0, "ratio": 0.8,
                 "unit": "% of one core", "status": "pass", "enforced": True, "ci90": [0.7, 0.9]},
                {"metric": "frame_pacing.interval_ms.p95", "gnome": None, "tuna": 13.3, "unit": "ms",
                 "status": "pass", "enforced": True}]}))
            (data / "sources.json").write_text(json.dumps({"gtk-shell": {
                "run_id": 5, "run_url": "https://example/5", "workflow": "ci.yml",
                "created_at": "2026-11-27T00:00:00Z", "head_sha": "1de2fbc73e"}}))
            out = Path(tmp) / "_site"
            S.build(data, out, built="test")
            page = (out / "index.html").read_text()
            self.assertIn('href="https://example/5"', page)
            self.assertIn("Tuna-only metrics", page)
            self.assertIn("frame_pacing.interval_ms.p95", page)
            self.assertIn("not measured", page)
            self.assertIn('class="replay"', page)
            self.assertNotIn("No current capture: gtk-shell", page)

    @unittest.skipUnless(HAVE_PIL, "python3-pil not installed")
    def test_measure_matches_tuna_parity_compare(self):
        from PIL import Image
        with tempfile.TemporaryDirectory() as tmp:
            g, t = Path(tmp) / "g.png", Path(tmp) / "t.png"
            Image.new("RGB", (10, 10), (0, 0, 0)).save(g)
            img = Image.new("RGB", (10, 10), (0, 0, 0))
            for x in range(10):
                img.putpixel((x, 0), (200, 200, 200))  # 10 of 100 pixels far off
                img.putpixel((x, 1), (20, 20, 20))     # 10 pixels within 24 levels
            img.save(t)
            *_, metrics = S.measure(g, t)
            self.assertAlmostEqual(metrics["off"], 10.0)
            self.assertAlmostEqual(metrics["mean"], (10 * 200 + 10 * 20) / 100)
            out = Path(tmp) / "pairs"
            S.compare_pair(g, t, out, "x")
            self.assertTrue(all((out / f"x-{s}.jpg").is_file() for s in ("gnome", "tuna", "diff")))


class Wiring(unittest.TestCase):
    def test_pages_workflow_runs_this_suite_on_every_edit(self):
        pages = (ROOT / ".github/workflows/pages.yml").read_text()
        self.assertIn("python3 scripts/lib/tuna-site-tests.py", pages)
        self.assertIn("scripts/tuna-site fetch", pages)
        self.assertIn("actions/deploy-pages@", pages)
        # Pull requests run pages.yml from ci.yml when they touch these
        # paths (scripts/ci-select-workflows).
        selector = (ROOT / "scripts/ci-select-workflows").read_text()
        for path in (".github/workflows/pages.yml", "scripts/tuna-site",
                     "scripts/lib/tuna-site-tests.py", "site/**"):
            self.assertIn(f'"{path}"', selector)
        # No ci.yml lane runs the site tooling (ci-select-lanes NO_LANE).
        self.assertNotIn("tuna-site", (ROOT / ".github/workflows/ci.yml").read_text())


if __name__ == "__main__":
    unittest.main()
