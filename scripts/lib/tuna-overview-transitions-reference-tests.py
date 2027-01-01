#!/usr/bin/env python3
"""scripts/tuna-overview-transitions-reference on synthetic captures.

The captures are made up here to exercise the distiller. They are NOT GNOME output
and must never be used as a reference.
"""
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "tuna-overview-transitions-reference"
IMAGE = "image sha256:synthetic\ngnome-shell-synthetic\n"
REFERENCE, RAW = "OVERVIEW-TRANSITIONS-REFERENCE ", "OVERVIEW-TRANSITIONS-RAW "
TITLE = "GNOME 51 overview transitions"
GRID = [0, 50, 100, 150, 200, 250, 300, 400, 500]
SEARCH = [0, 50, 100, 150, 200, 250]
NAMES = ["app-grid-show", "app-grid-hide", "search-show", "search-clear",
         "search-show-app-grid", "search-clear-app-grid", "app-grid-show-windows", "app-grid-hide-windows",
         "app-grid-show-neighbour", "app-grid-hide-neighbour"]
# A landscape and a portrait window: id and frame.
SWIPE = "app-grid-swipe-return"
SWIPE_TIMES = [0, 100, 200, 300, 400, 500, 600, 616]
SWIPE_DELTAS = [-8, -12, -24, -24, -30, -30]
RELEASE = [0, 50, 100, 150, 200, 250, 300, 350, 400]
WINDOWS = [{"id": 11, "frame": [10, 40, 640, 360]}, {"id": 12, "frame": [700, 40, 360, 560]}]
# On the second workspace.
NEIGHBOUR = {"id": 13, "frame": [40, 80, 480, 320], "workspace": 1}


def synthetic_capture():
    """Made-up linear motion; the numbers are as long as real ones."""
    def direction(name, times, state, opacity):
        def at(progress):
            def value(ends):
                return ends[0] + (ends[1] - ends[0]) * progress

            def actor(alpha=255, visible=True):
                return {"visible": visible, "opacity": 255, "paint_opacity": alpha,
                        "rect": [100.123456 + progress, 200.123456, 1000.123456, 600.123456]}

            return {"state": value(state), "card": actor(255 - value(opacity)), "app_display": actor(),
                    # Never laid out.
                    "thumbnails": actor(visible=False) | {"rect": [None] * 4},
                    "search_results": actor(value(opacity), visible=opacity != (0, 0))}

        settled = at(1)
        settled["search_results"]["visible"] = opacity[1] > 0
        return {
            "name": name,
            "transitions": [{"target": "Synthetic", "property": "value", "duration_ms": 123,
                             "mode": "MADE_UP", "delay_ms": 45, "since_ms": 0}],
            "samples": [{"t_ms": t, "png": f"{name}-{t}.png", **at(t / times[-1])} for t in times],
            "settled": {"png": f"{name}-settled.png", **settled},
        }

    def windowed(name, state):
        result = direction(name, GRID, state, (0, 0))
        for record, progress in ((*((s, s["t_ms"] / GRID[-1]) for s in result["samples"]), (result["settled"], 1))):
            record["previews"] = [
                {"id": w["id"], "visible": True, "opacity": 255, "paint_opacity": 255,
                 "rect": [w["frame"][0] + 100 * progress, 200, 300, 200]} for w in WINDOWS]
        return result | {"windows": json.loads(json.dumps(WINDOWS))}

    def neighbouring(name, state):
        result = windowed(name, state)
        for record, progress in ((*((s, s["t_ms"] / GRID[-1]) for s in result["samples"]), (result["settled"], 1))):
            record["neighbour"] = {
                "card": {"visible": True, "opacity": 255, "paint_opacity": 255,
                         "rect": [1300 - 100 * progress, 100, 900, 500]},
                "previews": [{"id": NEIGHBOUR["id"], "visible": True, "opacity": 255, "paint_opacity": 255,
                              "rect": [1400 - 100 * progress, 200, 300, 200]}]}
        return result | {"neighbour_window": dict(NEIGHBOUR)}

    return {
        "gnome_shell": "synthetic, not GNOME output", "monitor": "1280x800", "search_query": "made up",
        "directions": [direction("app-grid-show", GRID, (1, 2), (0, 0)),
                       direction("app-grid-hide", GRID, (2, 1), (0, 0)),
                       direction("search-show", SEARCH, (1, 1), (0, 255)),
                       direction("search-clear", SEARCH, (1, 1), (255, 0)),
                       direction("search-show-app-grid", SEARCH, (2, 2), (0, 255)),
                       direction("search-clear-app-grid", SEARCH, (2, 2), (255, 0)),
                       windowed("app-grid-show-windows", (1, 2)),
                       windowed("app-grid-hide-windows", (2, 1)),
                       neighbouring("app-grid-show-neighbour", (1, 2)),
                       neighbouring("app-grid-hide-neighbour", (2, 1))],
        "app_grid_swipe": synthetic_swipe(),
    }


def synthetic_swipe():
    """A made-up held swipe: the card shrinks as the state rises, then returns."""
    def at(state):
        def actor(width=1000.123456, height=600.123456, visible=True):
            return {"visible": visible, "opacity": 255, "paint_opacity": 255,
                    "rect": [100.123456, 200.123456, width, height]}

        return {"state": state, "card": actor(1200 / state, 700 / state), "app_display": actor(),
                "thumbnails": None, "search_results": actor(visible=False),
                "search_entry": actor(400, 36), "dash": actor(600, 96)}

    events = [{"phase": "BEGIN", "t_ms": 0, "dx": 0, "dy": 0}]
    events += [{"phase": "UPDATE", "t_ms": t, "dx": 0, "dy": dy} for t, dy in zip(SWIPE_TIMES[1:-1], SWIPE_DELTAS)]
    events.append({"phase": "END", "t_ms": SWIPE_TIMES[-1], "dx": 0, "dy": 0})
    return {
        "name": SWIPE, "input": "synthetic, not a touchpad", "fingers": 3, "natural_scroll": True,
        "events": events,
        "held": [{"t_ms": 400, "tracker_progress": 1.2267, "png": "swipe-held-0.png", **at(1.2267)},
                 {"t_ms": 600, "tracker_progress": 1.4267, "png": "swipe-held-1.png", **at(1.4267)}],
        "release": {
            "duration_ms": 220, "end_progress": 1,
            "transitions": [{"target": "Synthetic", "property": "value", "duration_ms": 220,
                             "mode": "MADE_UP", "delay_ms": 0, "since_ms": 0}],
            "samples": [{"t_ms": t, "png": f"swipe-release-{t}.png", **at(1.4267 - 0.4267 * min(t / 220, 1))}
                        for t in RELEASE],
        },
        "settled": {"png": "swipe-settled.png", **at(1)},
    }


class OverviewTransitionsReference(unittest.TestCase):
    def distil(self, capture, *args, missing=None, image=IMAGE, actions=False, summary=None):
        """Run the distiller; return the process and the reference, if any."""
        env = {k: v for k, v in os.environ.items() if k not in ("GITHUB_ACTIONS", "GITHUB_STEP_SUMMARY")}
        if actions:
            env["GITHUB_ACTIONS"] = "true"
        if summary:
            env["GITHUB_STEP_SUMMARY"] = str(summary)
        with tempfile.TemporaryDirectory() as tmp:
            directory, out = Path(tmp) / "capture", Path(tmp) / "reference.json"
            directory.mkdir()
            (directory / "overview-transitions.json").write_text(json.dumps(capture))
            (directory / "image.txt").write_text(image)
            for direction in synthetic_capture()["directions"]:
                for frame in (*direction["samples"], direction["settled"]):
                    if frame["png"] != missing:
                        (directory / frame["png"]).write_bytes(b"synthetic")
            swipe = synthetic_swipe()
            for frame in (*swipe["held"], *swipe["release"]["samples"], swipe["settled"]):
                if frame["png"] != missing:
                    (directory / frame["png"]).write_bytes(b"synthetic")
            done = subprocess.run(
                [sys.executable, "-I", str(SCRIPT), "--capture", str(directory), "--out", str(out), *args],
                capture_output=True, text=True, env=env)
            return done, json.loads(out.read_text()) if out.exists() else None

    def notices(self, done):
        """Each notice's title and text, unescaped as GitHub does."""
        found = []
        for line in done.stdout.splitlines():
            if line.startswith("::"):
                title, text = line.removeprefix("::notice title=").split("::", 1)
                self.assertLess(len(text), 4096)
                found.append((title, text.replace("%25", "%")))
        return found

    def assert_rejected(self, capture, message, **kwargs):
        done, reference = self.distil(capture, "--publish", actions=True, **kwargs)
        self.assertNotEqual(done.returncode, 0)
        self.assertIn(message, done.stderr)
        self.assertNotIn("Traceback", done.stderr)
        self.assertIsNone(reference)
        self.assertNotIn(REFERENCE, done.stdout)
        self.assertEqual(self.notices(done), [])
        last = done.stdout.splitlines()[-1]
        self.assertEqual(json.loads(last.removeprefix(RAW)), capture)

    def test_a_complete_capture_is_distilled_and_published(self):
        with tempfile.TemporaryDirectory() as tmp:
            summary = Path(tmp) / "summary.md"
            done, reference = self.distil(synthetic_capture(), "--publish", actions=True, summary=summary)
            self.assertEqual(done.returncode, 0, done.stderr)
            fenced = summary.read_text().split("```json\n")[1].split("```")[0]
        gnome = reference["gnome"]
        self.assertEqual(gnome["gnome_shell"], "synthetic, not GNOME output")
        self.assertEqual(gnome["image"][:2], ["image", "sha256:synthetic"])
        self.assertRegex(gnome["overview_transitions_js_sha256"], "^[0-9a-f]{64}$")
        directions = {d["name"]: d for d in reference["directions"]}
        self.assertEqual(list(directions), NAMES)
        windowed = directions["app-grid-show-windows"]
        self.assertEqual(windowed["windows"], WINDOWS)
        self.assertEqual([p["id"] for p in windowed["previews"]], [11, 12])
        self.assertEqual([r[0] for r in windowed["previews"][0]["rect"][:2]], [10, 20])
        self.assertEqual(windowed["previews"][1]["paint_opacity"], [255] * 9)
        self.assertEqual([p["id"] for p in windowed["settled"]["previews"]], [11, 12])
        # The committed reference's directions gain no fields.
        self.assertNotIn("previews", directions["app-grid-show"])
        self.assertNotIn("previews", directions["app-grid-show"]["settled"])
        neighbour = directions["app-grid-show-neighbour"]
        self.assertEqual(neighbour["windows"], WINDOWS)
        self.assertEqual([p["id"] for p in neighbour["previews"]], [11, 12])
        self.assertEqual(neighbour["neighbour"]["window"], NEIGHBOUR)
        self.assertEqual([r[0] for r in neighbour["neighbour"]["card"]["rect"][:2]], [1300, 1290])
        self.assertEqual([r[0] for r in neighbour["neighbour"]["previews"][0]["rect"][:2]], [1400, 1390])
        self.assertEqual([p["id"] for p in neighbour["neighbour"]["previews"]], [13])
        self.assertEqual(neighbour["neighbour"]["previews"][0]["paint_opacity"], [255] * 9)
        self.assertEqual(neighbour["settled"]["neighbour"]["previews"][0]["rect"], [1300, 200, 300, 200])
        self.assertNotIn("neighbour", windowed)
        show = directions["app-grid-show"]
        self.assertEqual(show["transitions"], synthetic_capture()["directions"][0]["transitions"])
        self.assertEqual((show["t_ms"], show["state"][:3]), (GRID, [1, 1.1, 1.2]))
        self.assertEqual(show["card"]["rect"][0], [100.1235, 200.1235, 1000.1235, 600.1235])
        self.assertEqual(show["thumbnails"]["rect"], [None] * 9)
        self.assertEqual(show["settled"]["state"], 2)
        self.assertEqual(directions["search-show"]["search_results"]["paint_opacity"], [0, 51, 102, 153, 204, 255])

        swipe = reference["app_grid_swipe"]
        self.assertEqual(swipe["name"], SWIPE)
        self.assertEqual([(e["phase"], e["t_ms"]) for e in swipe["events"]],
                         [("BEGIN", 0), *(("UPDATE", t) for t in SWIPE_TIMES[1:-1]), ("END", 616)])
        self.assertEqual([e["dy"] for e in swipe["events"][1:-1]], SWIPE_DELTAS)
        self.assertEqual([f["state"] for f in swipe["held"]], [1.2267, 1.4267])
        self.assertEqual([f["tracker_progress"] for f in swipe["held"]], [1.2267, 1.4267])
        self.assertIsNone(swipe["held"][0]["thumbnails"])
        for frame in (*swipe["held"], swipe["settled"]):
            self.assertEqual(frame["search_entry"]["rect"], [100.1235, 200.1235, 400, 36])
            self.assertEqual(frame["dash"]["rect"], [100.1235, 200.1235, 600, 96])
        # Only the swipe measures the search entry and the dash.
        for direction in directions.values():
            for record in (direction, direction["settled"]):
                self.assertNotIn("search_entry", record)
                self.assertNotIn("dash", record)
        release = swipe["release"]
        self.assertEqual((release["duration_ms"], release["end_progress"]), (220, 1))
        self.assertEqual(release["transitions"], synthetic_swipe()["release"]["transitions"])
        self.assertEqual(release["t_ms"], RELEASE)
        self.assertEqual((release["state"][0], release["state"][-1]), (1.4267, 1))
        for name in ("card", "app_display", "search_results", "search_entry", "dash"):
            self.assertEqual(len(release[name]["rect"]), len(RELEASE))
        self.assertIsNone(release["thumbnails"])
        self.assertEqual(swipe["settled"]["state"], 1)
        self.assertFalse(swipe["settled"]["search_results"]["visible"])

        # The log line, the summary and the notices all hold the reference.
        last = done.stdout.splitlines()[-1]
        self.assertEqual(json.loads(last.removeprefix(REFERENCE)), reference)
        self.assertEqual(json.loads(fenced), reference)
        (title, identity), *rest = self.notices(done)
        # GitHub keeps ten notices of a step: the swipe comes first, then the
        # neighbouring window's directions, which are long enough to be split.
        order = [*NAMES[8:], *NAMES[:8]]
        self.assertEqual([title, *(t for t, _ in rest)],
                         [TITLE, f"{TITLE}: {SWIPE} (1 of 2)", f"{TITLE}: {SWIPE} (2 of 2)",
                          *(f"{TITLE}: {name} ({i} of 2)" for name in NAMES[8:] for i in (1, 2)),
                          *(f"{TITLE}: {name}" for name in NAMES[:8])])
        swipe_notice = "".join(text for _, text in rest[:2])
        texts = ["".join(text for t, text in rest[2:] if t.split(" (")[0] == f"{TITLE}: {name}") for name in order]
        published = {d["name"]: d for d in map(json.loads, texts)}
        self.assertEqual(json.loads(identity) | {"directions": [published[name] for name in NAMES],
                                                 "app_grid_swipe": json.loads(swipe_notice)}, reference)
        self.assertNotIn("app_grid_swipe", json.loads(identity))

    def test_without_publish_only_the_file_is_written(self):
        done, reference = self.distil(synthetic_capture(), actions=True)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertIsNotNone(reference)
        self.assertNotIn(REFERENCE, done.stdout)
        self.assertEqual(self.notices(done), [])

    def test_a_direction_too_long_for_a_notice_continues_in_the_next(self):
        capture = synthetic_capture()
        capture["directions"][0]["transitions"] *= 40
        capture["directions"][0]["transitions"][0]["target"] = "100%" * 300
        done, reference = self.distil(capture, "--publish", actions=True)
        self.assertEqual(done.returncode, 0, done.stderr)
        parts = [(t, text) for t, text in self.notices(done) if "app-grid-show (" in t]
        self.assertGreater(len(parts), 1)
        self.assertEqual(parts[0][0], f"{TITLE}: app-grid-show (1 of {len(parts)})")
        self.assertEqual(json.loads("".join(text for _, text in parts)), reference["directions"][0])

    def test_an_absent_actor_stays_null(self):
        capture = synthetic_capture()
        for sample in (*capture["directions"][0]["samples"], capture["directions"][0]["settled"]):
            sample["thumbnails"] = None
        done, reference = self.distil(capture)
        self.assertEqual(done.returncode, 0, done.stderr)
        self.assertIsNone(reference["directions"][0]["thumbnails"])

    def test_incomplete_or_still_directions_are_rejected(self):
        for message, change in (
                ("directions are", lambda d: d.pop()),
                ("app-grid-show: GNOME ran no transition", lambda d: d[0]["transitions"].clear()),
                ("app-grid-show: samples at", lambda d: d[0]["samples"].pop(3)),
                ("search-show: samples at", lambda d: d[2]["samples"].pop()),
                ("app-grid-hide: the sampled values never move",
                 lambda d: [s.update(state=1) for s in d[1]["samples"]]),
                # A session's first search: GNOME shows its results without a fade.
                ("search-show: the sampled values never move",
                 lambda d: [s["search_results"].update(paint_opacity=255) for s in d[2]["samples"]]),
                ("search-clear: the sampled values never move",
                 lambda d: [s["search_results"].update(paint_opacity=255) for s in d[3]["samples"]]),
                ("app-grid-show: transition: missing delay_ms", lambda d: d[0]["transitions"][0].pop("delay_ms")),
                ("app-grid-show: transition: missing mode", lambda d: d[0]["transitions"][0].pop("mode")),
                ("app-grid-show: transition of value has no duration",
                 lambda d: d[0]["transitions"][0].update(duration_ms=0)),
                ("app-grid-show at 50 ms: missing state", lambda d: d[0]["samples"][1].update(state=None)),
                ("app-grid-show at 50 ms: missing png", lambda d: d[0]["samples"][1].pop("png")),
                ("app-grid-show at 50 ms: missing thumbnails", lambda d: d[0]["samples"][1].pop("thumbnails")),
                ("app-grid-show at 50 ms: missing card", lambda d: d[0]["samples"][1].update(card=None)),
                ("search-show at 0 ms: missing search_results",
                 lambda d: d[2]["samples"][0].update(search_results=None)),
                ("app-grid-show at 0 ms: card: missing opacity",
                 lambda d: d[0]["samples"][0]["card"].pop("opacity")),
                ("app-grid-show at 0 ms: card: missing visible",
                 lambda d: d[0]["samples"][0]["card"].pop("visible")),
                ("app-grid-show at 0 ms: card: missing rect",
                 lambda d: d[0]["samples"][0]["card"].update(rect=[None] * 4)),
                ("search-clear: missing settled", lambda d: d[3].update(settled=None)),
                ("app-grid-show: settled at state 1", lambda d: d[0]["settled"].update(state=1)),
                ("search-show: settled at state 1 with search hidden",
                 lambda d: d[2]["settled"]["search_results"].update(visible=False)),
                ("capture is malformed", lambda d: d[3].pop("samples"))):
            with self.subTest(message=message):
                capture = synthetic_capture()
                change(capture["directions"])
                self.assert_rejected(capture, message)

    def test_missing_changing_or_still_previews_are_rejected(self):
        show, hide = "app-grid-show-windows", "app-grid-hide-windows"

        def still(d):
            for sample in d[6]["samples"]:
                sample["previews"][1]["rect"] = [700, 200, 300, 200]

        for message, change in (
                (f"{show}: missing windows", lambda d: d[6].pop("windows")),
                (f"{show}: fewer than two windows", lambda d: d[6]["windows"].pop()),
                (f"{show}: repeated window", lambda d: d[6]["windows"][1].update(id=11)),
                (f"{show}: window 11: missing frame", lambda d: d[6]["windows"][0].pop("frame")),
                (f"{show} at 0 ms: missing previews", lambda d: d[6]["samples"][0].pop("previews")),
                (f"{hide} at 50 ms: previews of [11], expected [11, 12]",
                 lambda d: d[7]["samples"][1]["previews"].pop()),
                (f"{hide} at 50 ms: previews of [11, 13], expected [11, 12]",
                 lambda d: d[7]["samples"][1]["previews"][1].update(id=13)),
                (f"{show} settled: previews of [], expected [11, 12]",
                 lambda d: d[6]["settled"]["previews"].clear()),
                (f"{show} at 0 ms: preview 11: missing opacity",
                 lambda d: d[6]["samples"][0]["previews"][0].pop("opacity")),
                (f"{show} at 0 ms: preview 11: missing rect",
                 lambda d: d[6]["samples"][0]["previews"][0].update(visible=False, rect=[None] * 4)),
                (f"{show}: preview 12 never moves", still)):
            with self.subTest(message=message):
                capture = synthetic_capture()
                change(capture["directions"])
                self.assert_rejected(capture, message)

    def test_a_missing_neighbour_card_or_preview_is_rejected(self):
        show, hide = "app-grid-show-neighbour", "app-grid-hide-neighbour"

        def sample(d, i=0):
            return d[8]["samples"][i]["neighbour"]

        def still(index, actor):
            def change(d):
                for s in d[index]["samples"]:
                    neighbour = s["neighbour"]
                    (neighbour["card"] if actor == "card" else neighbour["previews"][0])["rect"] = [1, 2, 3, 4]
            return change

        for message, change in (
                (f"{show}: neighbour: card never moves", still(8, "card")),
                (f"{hide}: neighbour: card never moves", still(9, "card")),
                (f"{show}: neighbour: preview 13 never moves", still(8, "preview")),
                (f"{hide}: neighbour: preview 13 never moves", still(9, "preview")),
                (f"{show}: missing neighbour_window", lambda d: d[8].pop("neighbour_window")),
                (f"{show}: neighbour: window 13: missing frame", lambda d: d[8]["neighbour_window"].pop("frame")),
                (f"{show}: neighbour: window 13: on workspace 0, not 1",
                 lambda d: d[8]["neighbour_window"].update(workspace=0)),
                (f"{show}: neighbour: window 11: also on the active workspace",
                 lambda d: d[8]["neighbour_window"].update(id=11)),
                (f"{show} at 0 ms: missing neighbour", lambda d: d[8]["samples"][0].pop("neighbour")),
                (f"{show} at 50 ms: neighbour: missing card", lambda d: sample(d, 1).update(card=None)),
                (f"{show} at 0 ms: neighbour: card: missing rect",
                 lambda d: sample(d)["card"].update(visible=False, rect=[None] * 4)),
                (f"{show} at 0 ms: neighbour: previews of [], expected [13]",
                 lambda d: sample(d)["previews"].clear()),
                (f"{show} at 0 ms: neighbour: preview 13: missing rect",
                 lambda d: sample(d)["previews"][0].update(visible=False, rect=[None] * 4)),
                (f"{hide} settled: missing neighbour", lambda d: d[9]["settled"].pop("neighbour"))):
            with self.subTest(message=message):
                capture = synthetic_capture()
                change(capture["directions"])
                self.assert_rejected(capture, message)

    def test_a_missing_or_wrong_held_swipe_is_rejected(self):
        def event(capture, i, **fields):
            capture["app_grid_swipe"]["events"][i].update(fields)

        for message, change in (
                (f"{SWIPE}: missing swipe", lambda c: c.update(app_grid_swipe={})),
                (f"{SWIPE}: missing swipe", lambda c: c["app_grid_swipe"].update(name="other")),
                (f"{SWIPE}: not a 3-finger swipe with natural scrolling",
                 lambda c: c["app_grid_swipe"].update(fingers=2)),
                (f"{SWIPE}: not a 3-finger swipe with natural scrolling",
                 lambda c: c["app_grid_swipe"].update(natural_scroll=False)),
                (f"{SWIPE}: events are not a BEGIN", lambda c: c["app_grid_swipe"]["events"].pop()),
                (f"{SWIPE}: events are not a BEGIN", lambda c: event(c, 0, phase="UPDATE")),
                (f"{SWIPE}: events are not a BEGIN", lambda c: event(c, 7, phase="UPDATE")),
                (f"{SWIPE}: events at", lambda c: event(c, 7, t_ms=700)),
                (f"{SWIPE}: UPDATE movements are not", lambda c: event(c, 2, dy=-13)),
                (f"{SWIPE}: expected two held frames", lambda c: c["app_grid_swipe"]["held"].pop()),
                (f"{SWIPE}: held frame 1: missing tracker_progress",
                 lambda c: c["app_grid_swipe"]["held"][1].pop("tracker_progress")),
                (f"{SWIPE}: held frame 0: missing card", lambda c: c["app_grid_swipe"]["held"][0].update(card=None)),
                (f"{SWIPE}: held frame 0: missing search_results",
                 lambda c: c["app_grid_swipe"]["held"][0].pop("search_results")),
                (f"{SWIPE}: held frame 1: missing thumbnails",
                 lambda c: c["app_grid_swipe"]["held"][1].pop("thumbnails")),
                (f"{SWIPE}: held frame 0: missing search_entry",
                 lambda c: c["app_grid_swipe"]["held"][0].pop("search_entry")),
                (f"{SWIPE}: held frame 1: missing dash", lambda c: c["app_grid_swipe"]["held"][1].update(dash=None)),
                (f"{SWIPE} settled: missing search_entry",
                 lambda c: c["app_grid_swipe"]["settled"].update(search_entry=None)),
                (f"{SWIPE} settled: missing dash", lambda c: c["app_grid_swipe"]["settled"].pop("dash")),
                (f"{SWIPE}: held frame 0: state 1.2267 is not the tracker's progress 1.3",
                 lambda c: c["app_grid_swipe"]["held"][0].update(tracker_progress=1.3)),
                (f"{SWIPE}: held frame 0: card is not visible",
                 lambda c: c["app_grid_swipe"]["held"][0]["card"].update(visible=False)),
                (f"{SWIPE}: held progress [1, 1.4267] does not increase above 1",
                 lambda c: c["app_grid_swipe"]["held"][0].update(state=1, tracker_progress=1)),
                (f"{SWIPE}: held progress [1.4267, 1.2267] does not increase above 1",
                 lambda c: c["app_grid_swipe"]["held"].reverse()),
                (f"{SWIPE}: the card does not shrink across the held frames",
                 lambda c: c["app_grid_swipe"]["held"][1]["card"].update(rect=[0, 0, 2000, 2000])),
                (f"{SWIPE}: missing release", lambda c: c["app_grid_swipe"].update(release=None)),
                (f"{SWIPE}: release to 2 over 220 ms",
                 lambda c: c["app_grid_swipe"]["release"].update(end_progress=2)),
                (f"{SWIPE}: release to 1 over 0 ms",
                 lambda c: c["app_grid_swipe"]["release"].update(duration_ms=0)),
                (f"{SWIPE}: missing settled", lambda c: c["app_grid_swipe"].update(settled=None)),
                (f"{SWIPE}: settled at state 2 with search hidden",
                 lambda c: c["app_grid_swipe"]["settled"].update(state=2)),
                (f"{SWIPE}: settled at state 1 with search shown",
                 lambda c: c["app_grid_swipe"]["settled"]["search_results"].update(visible=True))):
            with self.subTest(message=message):
                capture = synthetic_capture()
                change(capture)
                self.assert_rejected(capture, message)
        capture = synthetic_capture()
        del capture["app_grid_swipe"]
        self.assert_rejected(capture, "capture is missing app_grid_swipe")

    def test_a_missing_or_wrong_swipe_release_is_rejected(self):
        def release(capture):
            return capture["app_grid_swipe"]["release"]

        def states(capture, *values):
            for sample, value in zip(release(capture)["samples"], values):
                sample["state"] = value

        where = f"{SWIPE}: release"
        for message, change in (
                (f"{where}: samples at", lambda c: release(c).pop("samples")),
                (f"{where}: samples at", lambda c: release(c)["samples"].pop()),
                (f"{where}: samples at", lambda c: release(c)["samples"][1].update(t_ms=60)),
                (f"{where}: GNOME ran no transition", lambda c: release(c).pop("transitions")),
                (f"{where}: GNOME ran no transition", lambda c: release(c).update(transitions=[])),
                (f"{where}: no transition has a duration",
                 lambda c: release(c)["transitions"][0].update(duration_ms=0)),
                (f"{where}: transition: missing mode", lambda c: release(c)["transitions"][0].pop("mode")),
                (f"{where} at 50 ms: missing png", lambda c: release(c)["samples"][1].pop("png")),
                (f"{where} at 50 ms: missing card", lambda c: release(c)["samples"][1].update(card=None)),
                (f"{where} at 0 ms: missing search_entry", lambda c: release(c)["samples"][0].pop("search_entry")),
                (f"{where} at 400 ms: missing dash", lambda c: release(c)["samples"][8].update(dash=None)),
                (f"{where}: state starts at 1.3, not at the held progress 1.4267", lambda c: states(c, 1.3)),
                # Never moves.
                (f"{where}: state does not fall to 1", lambda c: states(c, *[1.4267] * 9)),
                (f"{where}: state does not fall to 1", lambda c: states(c, 1.4267, 1.2, 1.3)),
                (f"{where}: state does not fall to 1",
                 lambda c: release(c)["samples"][8].update(state=0.9))):
            with self.subTest(message=message):
                capture = synthetic_capture()
                change(capture)
                self.assert_rejected(capture, message)

    def test_a_failed_or_unidentified_capture_and_a_missing_frame_are_rejected(self):
        self.assert_rejected(synthetic_capture() | {"error": "fake boom", "stage": "search-show"},
                             "capture failed in search-show: fake boom")
        for field in ("gnome_shell", "monitor", "search_query", "directions"):
            with self.subTest(field=field):
                capture = synthetic_capture()
                del capture[field]
                self.assert_rejected(capture, f"capture is missing {field}")
        self.assert_rejected(synthetic_capture(), "image.txt has no image identity", image="\n")
        for frame in ("app-grid-hide-400.png", "search-clear-settled.png", "swipe-held-1.png", "swipe-release-200.png",
                      "swipe-settled.png"):
            with self.subTest(frame=frame):
                self.assert_rejected(synthetic_capture(), f"frame {frame} is missing", missing=frame)


if __name__ == "__main__":
    unittest.main()
