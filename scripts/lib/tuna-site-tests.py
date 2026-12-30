#!/usr/bin/env python3
"""Self-test for scripts/tuna-site (docs/site.md): artifact selection and
extraction, the data each section reads, and a build that degrades to
"No current capture" for every missing artifact instead of failing."""
import importlib.machinery
import importlib.util
import json
import tempfile
import unittest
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

LEDGER = [{"id": ident, "behavior": behavior, "status": status} for ident, behavior, status in (
    ("P-OV-01", "Super opens the overview", "pass"), ("P-OV-02", "Workspace strip", "partial"),
    ("P-WM-06", "Popovers", "pass (nested)"), ("P-ZZ-01", "Something new", "untested"),
    ("P-EX-AGENT", "A Tuna extra, not a GNOME 51 behavior", "pass"))]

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


def main_run(run_id, event="push", workflow="ci.yml", **fields):
    """A run of o/r's own main, as the runs API describes one."""
    return {"id": run_id, "event": event, "head_branch": "main", "status": "completed", "conclusion": "success",
            "path": f".github/workflows/{workflow}", "head_repository": {"full_name": "o/r"}, **fields}


def held(artifact_id, name, run_id, branch="main", head_repository_id=1, expired=False):
    """An artifact as the repository's artifact listing describes one."""
    return {"id": artifact_id, "name": name, "expired": expired,
            "workflow_run": {"id": run_id, "head_branch": branch, "repository_id": 1,
                             "head_repository_id": head_repository_id}}


class Fetch(unittest.TestCase):
    def fake_api(self, runs, artifacts, jobs=None, releases=()):
        calls = []
        by_id = {run["id"]: run for run in runs}

        def get(path):
            calls.append(path)
            url = urlsplit(path)
            query = parse_qs(url.query)
            if url.path.endswith("/releases"):
                return list(releases)
            if url.path.endswith("/actions/artifacts") or url.path.endswith("/jobs"):
                size, page = int(query["per_page"][0]), int(query.get("page", ["1"])[0])
                self.assertLessEqual(size, 100, "the API's largest page")
                if url.path.endswith("/jobs"):
                    run_id = int(url.path.split("/")[-2])
                    rows = [{"name": n, "conclusion": c} for n, c in (jobs or {}).get(run_id, {}).items()]
                    key = "jobs"
                else:
                    rows = [row for row in artifacts if row["name"] == query["name"][0]]
                    key = "artifacts"
                return {key: rows[(page - 1) * size:page * size]}
            return by_id[int(url.path.rsplit("/", 1)[1])]
        return get, calls

    def test_newest_successful_run_with_an_unexpired_artifact_wins(self):
        runs = [main_run(3, conclusion="failure"), main_run(2), main_run(1, "schedule")]
        artifacts = [held(30, "gtk-shell", 3), held(20, "gtk-shell", 2, expired=True), held(10, "gtk-shell", 1)]
        get, _ = self.fake_api(runs, artifacts)
        run, artifact, conclusion = S.newest_artifact(get, "o/r", "ci.yml", "gtk-shell")
        self.assertEqual((run["id"], artifact["id"], conclusion), (1, 10, "success"))

    def test_the_producing_jobs_result_decides_not_the_runs(self):
        # ci.yml has many lanes: one red lane elsewhere must not hide a
        # screenshot its own job took.
        runs = [main_run(3, conclusion="failure"), main_run(2, conclusion="failure"), main_run(1)]
        artifacts = [held(n * 10, "native-tuna-reference", n) for n in (3, 2, 1)]
        jobs = {3: {"native-tuna-reference": "failure"}, 2: {"native-tuna-reference": "success"}}
        get, _ = self.fake_api(runs, artifacts, jobs)
        run, _, conclusion = S.newest_artifact(get, "o/r", "ci.yml", "native-tuna-reference",
                                               "native-tuna-reference")
        self.assertEqual((run["id"], conclusion), (2, "success"))

    def test_a_failed_job_stands_in_only_where_allowed_and_only_without_a_success(self):
        runs = [main_run(2, workflow="runa.yml"), main_run(1, workflow="runa.yml")]
        artifacts = [held(20, "runa-parity", 2), held(10, "runa-parity", 1)]
        both_failed = {2: {"runa": "failure"}, 1: {"runa": "failure"}}
        get, _ = self.fake_api(runs, artifacts, both_failed)
        self.assertEqual(S.newest_artifact(get, "o/r", "runa.yml", "runa-parity", "runa"), (None, None, None))
        run, _, conclusion = S.newest_artifact(get, "o/r", "runa.yml", "runa-parity", "runa", True)
        self.assertEqual((run["id"], conclusion), (2, "failure"))
        get, _ = self.fake_api(runs, artifacts, {2: {"runa": "failure"}, 1: {"runa": "success"}})
        run, _, conclusion = S.newest_artifact(get, "o/r", "runa.yml", "runa-parity", "runa", True)
        self.assertEqual((run["id"], conclusion), (1, "success"))
        # A cancelled or running job never stands in.
        get, _ = self.fake_api(runs, artifacts, {2: {"runa": "cancelled"}, 1: {"runa": None}})
        self.assertEqual(S.newest_artifact(get, "o/r", "runa.yml", "runa-parity", "runa", True),
                         (None, None, None))

    def test_only_this_repositorys_own_main_runs_of_the_workflow_count(self):
        others = [
            main_run(9, "pull_request"),
            main_run(8, head_repository={"full_name": "fork/r"}),
            main_run(7, head_repository=None),
            main_run(6, workflow="other.yml"),
            main_run(5, conclusion="failure"),
        ]
        artifacts = [held(run["id"] * 10, "gtk-shell", run["id"]) for run in others]
        # Another branch, or a fork's branch called main: not even looked up.
        artifacts += [held(40, "gtk-shell", 4, branch="topic"), held(41, "gtk-shell", 4, head_repository_id=2)]
        get, calls = self.fake_api(others, artifacts)
        self.assertEqual(S.newest_artifact(get, "o/r", "ci.yml", "gtk-shell"), (None, None, None))
        self.assertFalse([c for c in calls if c.endswith("/runs/4")])
        get, _ = self.fake_api(others + [main_run(1)], artifacts + [held(10, "gtk-shell", 1)])
        self.assertEqual(S.newest_artifact(get, "o/r", "ci.yml", "gtk-shell")[0]["id"], 1)
        # GitHub compares repository names without case.
        self.assertEqual(S.newest_artifact(get, "O/R", "ci.yml", "gtk-shell")[0]["id"], 1)

    def test_an_artifact_behind_a_page_of_pull_request_ones_is_found(self):
        artifacts = [held(1000 + n, "overview-demo", n, branch="topic") for n in range(150)]
        artifacts.append(held(1, "overview-demo", 500))
        get, _ = self.fake_api([main_run(500)], artifacts)
        self.assertEqual(S.newest_artifact(get, "o/r", "ci.yml", "overview-demo")[1]["id"], 1)

    def test_the_cost_does_not_grow_with_history(self):
        # Hundreds of failed runs on main, none usable: the old search walked
        # every run and ran out of requests.
        names = {key: name for key, (_, name, _) in S.ARTIFACTS.items()}
        runs, artifacts = [], []
        for key, (workflow, name, _) in S.ARTIFACTS.items():
            for n in range(400):
                run_id = len(runs) + 1
                runs.append(main_run(run_id, workflow=workflow, conclusion="failure"))
                artifacts.append(held(run_id, name, run_id))
        get, calls = self.fake_api(runs, artifacts)
        with tempfile.TemporaryDirectory() as tmp:
            sources = S.fetch(Path(tmp), "o/r", None, get=get)
        self.assertTrue(all("missing" in record for record in sources.values()))
        self.assertLess(len(calls), len(names) * (3 * S.MAX_CANDIDATES + S.MAX_PAGES))
        self.assertLess(len(calls), 700)

    def test_the_newest_v1_release_is_recorded(self):
        releases = [
            {"tag_name": "v1.0.0-beta.4", "published_at": "2026-12-03T00:00:00Z", "html_url": "https://x/b4"},
            {"tag_name": "v1.0.0-beta.3", "published_at": "2026-11-14T00:00:00Z"},
            {"tag_name": "baseline-gnome51", "published_at": "2026-12-20T00:00:00Z"},
            {"tag_name": "v1.0.0-beta.5", "published_at": None, "draft": True},
        ]
        get, _ = self.fake_api([], [], releases=releases)
        with tempfile.TemporaryDirectory() as tmp:
            S.fetch(Path(tmp), "o/r", None, get=get)
            self.assertEqual(json.loads((Path(tmp) / "release.json").read_text())["tag"], "v1.0.0-beta.4")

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
                         head_sha="abc1234def", created_at="2026-11-27T08:49:10Z", conclusion="failure")]
        get, _ = self.fake_api(runs, [held(99, "gtk-shell", 7)], {7: {"gtk-shell": "failure"}})

        def fetch_zip(artifact, path):
            self.assertEqual(artifact["id"], 99)
            write_zip(path, {"motion-pairing/comparison.json": json.dumps(COMPARISON)})

        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            sources = S.fetch(out, "o/r", None, get=get, fetch_zip=fetch_zip)
            self.assertEqual(set(sources), set(S.ARTIFACTS))
            self.assertEqual(set(S.PRODUCERS), set(S.ARTIFACTS))
            self.assertEqual(sources["gtk-shell"]["run_id"], 7)
            self.assertEqual(sources["gtk-shell"]["members"], ["motion-pairing/comparison.json"])
            self.assertIn("the job that made it failed", S.run_label(sources["gtk-shell"]))
            self.assertIn("missing", sources["marlin-performance"])
            self.assertEqual(json.loads((out / "sources.json").read_text()), sources)

    def test_fetch_survives_a_bad_zip(self):
        runs = [main_run(n + 1, workflow=workflow) for n, (workflow, _, _) in enumerate(S.ARTIFACTS.values())]
        artifacts = [held(n + 1, name, n + 1) for n, (_, name, _) in enumerate(S.ARTIFACTS.values())]
        jobs = {n + 1: {S.PRODUCERS[key][0]: "success"} for n, key in enumerate(S.ARTIFACTS)}
        get, _ = self.fake_api(runs, artifacts, jobs)
        with tempfile.TemporaryDirectory() as tmp:
            sources = S.fetch(Path(tmp), "o/r", None, get=get,
                              fetch_zip=lambda artifact, path: Path(path).write_text("not a zip"))
            self.assertTrue(all("fetch failed" in s["missing"] for s in sources.values()))


class Parsing(unittest.TestCase):
    def test_ledger_rows_and_counts(self):
        rows = S.ledger_rows(LEDGER)
        self.assertEqual([r["id"] for r in rows], ["P-OV-01", "P-OV-02", "P-WM-06", "P-ZZ-01"])
        areas, totals = S.ledger_summary(rows)
        self.assertEqual([a for a, _ in areas], ["OV", "WM", "ZZ"])
        self.assertEqual(dict(areas)["OV"], {"pass": 1, "partial": 1})
        self.assertEqual(totals, {"pass": 1, "partial": 1, "pass (nested)": 1, "untested": 1})

    def test_missing_ledger_is_empty(self):
        self.assertEqual(S.ledger_rows([]), [])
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

    def test_the_shell_status_follows_the_packaging(self):
        self.assertIn("still start the older GTK shell", S.shell_status(False))
        self.assertIn("starts by default", S.shell_status(True))
        self.assertEqual(S.runa_is_default(), "runa-tuna" in (ROOT / "packaging/arch/PKGBUILD").read_text())

    def test_runa_cost_follows_the_measurement(self):
        def row(shell, mib, cpu):
            return {"shell": shell, "scale": 1.0, "shell_mib": mib, "overview": {"shell_cpu": cpu}}
        text = S.runa_cost({"results": [row("gtk", 200, 0.4), row("runa", 150, 0.6)]})
        self.assertIn("25% less shell memory", text)
        self.assertIn("50% more shell CPU", text)
        self.assertEqual(S.runa_cost({"results": [row("gtk", 200, 0), row("runa", 150, 0.6)]}), "")
        self.assertEqual(S.runa_cost(None), "")

    def test_architecture_diagram_is_accessible(self):
        gnome, tuna = S.svg_architecture()
        for svg, ident in ((gnome, "arch-gnome"), (tuna, "arch-tuna")):
            self.assertIn(f'aria-labelledby="{ident}-t {ident}-d"', svg)
            self.assertIn(f'<title id="{ident}-t">', svg)
            self.assertIn(f'<desc id="{ident}-d">', svg)
        self.assertIn("runa-tuna", tuna)
        self.assertIn("A compositor crash still ends the session.", tuna)


class Build(unittest.TestCase):
    def test_empty_data_degrades_every_section(self):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp) / "_site"
            ctx = S.build(Path(tmp) / "no-data", out, built="test")
            page = (out / "index.html").read_text()
            self.assertIn("slop copy", page)
            self.assertIn("No current capture: runa-parity from runa.yml", page)
            self.assertIn("Built with Rune, not GTK", page)
            for ident in ("rune", "different", "crash", "architecture", "tiling", "side-by-side", "motion", "benchmarks",
                          "compare", "ledger", "verified", "sources", "features", "runa", "differences",
                          "desktops"):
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
            self.assertIn('/docs/parity/P-OV-01.md"><code>P-OV-01</code>', page)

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

    def test_a_gpu_report_and_the_release_render(self):
        with tempfile.TemporaryDirectory() as tmp:
            data = Path(tmp) / "data"
            (data / "runa-gpu-report").mkdir(parents=True)
            result = {"shell": "runa", "scale": 1.0, "ready": 0.86, "shell_mib": 146.2,
                      "overview": {"shell_cpu": 0.36, "compositor_cpu": 0.99},
                      "frames": {"median": 16.7, "p95": 26.6, "late": 6.7, "opening": {"pause": 87.4}}}
            gnome = {"shell": "gnome", "version": "51.0", "scale": 1.0, "ready": 0.9, "shell_mib": 240,
                     "overview": {"shell_cpu": 2.0}, "frames": {"median": 16.7, "p95": 17.1, "late": 0.0}}
            (data / "runa-gpu-report/report.json").write_text(json.dumps(
                {"devices": [["Radeon 8060S", "radv", True]], "results": [result, gnome]}))
            (data / "release.json").write_text(json.dumps({"tag": "v1.0.0-beta.9"}))
            out = Path(tmp) / "_site"
            S.build(data, out, built="test")
            page = (out / "index.html").read_text()
            self.assertIn("Radeon 8060S (radv)", page)
            self.assertIn('<th scope="row">Runa</th><td>1×</td><td>0.86</td><td>146</td>', page)
            self.assertIn("<td>6.7</td><td>87.4</td></tr>", page)
            self.assertIn('<th scope="row">GNOME 51.0</th><td>1×</td><td>0.90</td><td>240</td><td>2.00</td><td>—</td>',
                          page)
            self.assertIn("Beta (1.0.0-beta.9)", page)
            (data / "runa-gpu-report/report.json").write_text('{"results": [1]}')
            self.assertIsNone(S.gpu_report(data))

    @unittest.skipUnless(HAVE_PIL, "python3-pil not installed")
    def test_runa_screens_illustrate_the_features(self):
        from PIL import Image
        features = S.load_features()
        states = [f["state"] for group in features for f in group["features"]]
        self.assertEqual(len(states), len(set(states)))
        # Every state is one runa/parity takes a picture of.
        parity = (ROOT / "runa/parity").read_text()
        for state in states:
            self.assertIn(f'"{state}"', parity)
        with tempfile.TemporaryDirectory() as tmp:
            data = Path(tmp) / "data"
            (data / "runa-parity/runa").mkdir(parents=True)
            Image.new("RGB", (1280, 800)).save(data / "runa-parity/runa/01-desktop.png")
            out = Path(tmp) / "_site"
            S.build(data, out, built="test")
            page = (out / "index.html").read_text()
            self.assertIn('src="img/features/01-desktop-640.jpg"', page)
            self.assertNotIn("Screens of Runa Tuna taken by CI", page)
            self.assertTrue((out / "img/features/01-desktop.jpg").is_file())
            self.assertNotIn("03-quick-settings-640.jpg", page)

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
