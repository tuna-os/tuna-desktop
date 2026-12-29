"""The paired GNOME 51 comparison of the accessibility preferences
(scripts/lib/vm_a11y_prefs.py, P-A11Y-05).

The sequence runs end to end against a simulated session on a virtual clock,
and with one thing broken at a time. The comparison is tested on the member
files those runs write. None of this is a measurement of GNOME.

The simulated GNOME follows GNOME Shell 51.0's source:
- js/ui/status/accessibility.js: the menu's rows, and when the indicator shows
- data/theme/gnome-shell-sass/_drawing.scss: the panel button's `:focus` fill
- js/ui/overviewControls.js and js/misc/animationUtils.js: the overview eases
  for 250 ms unless animations are off, and never reads reduced-motion (only
  windowManager.js, boxpointer.js, unlockDialog.js and screenShield.js do)
- js/ui/main.js `_shouldEnableAnimations`: software rendering inhibits
  animations whatever enable-animations says
- js/misc/introspect.js: AnimationsEnabled is the value after that inhibition
- js/ui/panel.js: Escape in the bar only focuses the default window, so with
  none open the key focus stays
- js/ui/main.js `pushModal`/`popModal`: closing the overview restores it
- mutter src/core/window.c `meta_window_focus`: a window taking focus drops it
Its tree is that of tests/a11y/gnome51/*.json."""
import contextlib
import functools
import importlib.machinery
import importlib.util
import io
import json
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts" / "lib"))
import vm_a11y_prefs as prefs  # noqa: E402
import vm_desktop_gates  # noqa: E402
import vm_guest_agent  # noqa: E402

GUEST = ROOT / "packaging" / "marlin" / "vm-lane" / "tuna-vm-a11y-prefs"
PROVENANCE = {"commit": "c" * 40, "base_image": "ghcr.io/tuna-os/marlin@sha256:1"}
FEATURES = ["High Contrast", "Zoom", "Large Text", "Screen Reader", "Screen Keyboard", "Visual Alerts",
            "Sticky Keys", "Slow Keys", "Bounce Keys", "Mouse Keys"]
WIDTH, HEIGHT = 1280, 800
TITLE = "title=P-A11Y-05 accessibility preferences pair"


class Session:
    """A desktop session: the QMP device, the guest probe and the clock in
    one. GNOME names its rows only by the label in them and keeps a focused
    button lit; Tuna nests each button's toggle and clears the fill. GNOME's
    overview ignores reduced-motion and Tuna's snaps at `reduce`. `broken`
    names the one thing that goes wrong, `capture` how long a screendump
    takes, `software` a session without hardware rendering, where GNOME
    inhibits animations and Tuna's are forced on."""
    BAR = {"start": (0, 0, 62, 32), "centre": (570, 0, 140, 32), "a11y": (1150, 0, 40, 32), "end": (1190, 0, 90, 32)}

    def __init__(self, profile="gnome", broken=None, capture=0.03, software=False, skew=0.0):
        self.tuna, self.broken, self.capture = profile == "tuna", broken, capture
        self.software, self.skew = software, skew
        self.now, self.keys_sent, self.held = 50.0, [], set()
        self.settings = {name: "false" for name in prefs.BASELINE}
        self.settings.update({"text-scaling-factor": "1.25", "keyboard-focus-visible-timeout": "7",
                              "reduced-motion": "reduce", "enable-animations": "false"})
        if "read-aloud" in self.settings:
            self.settings["read-aloud"] = "true"  # the schema's default
        self.original = dict(self.settings)
        self.menu, self.focus, self.lit_at = False, None, 0.0
        self.overview, self.moved_at = False, -10.0
        self.client, self.before_overview = None, None
        self.names = {"start": "Activities", "centre": "Date and Time" if self.tuna else "",
                      "a11y": "Accessibility", "end": "System"}

    # The lane's clock.
    def monotonic(self):
        return self.now

    time = monotonic

    def sleep(self, seconds):
        self.now += seconds

    # QMP.
    def keys(self, *names):
        self.keys_sent.append(names)
        self.now += 0.15
        if names == ("ctrl", "alt", "tab"):
            self.focus = "end" if self.broken == "wrong control" else "start"
        elif names == ("tab",):
            self.focus = "centre"
        elif names == ("esc",):
            if self.menu:
                self.menu = self.broken == "menu stays"
            elif self.overview:
                self.toggle()
            elif self.tuna:
                self.focus = None
        self.lit_at = self.now

    def toggle(self):
        self.overview, self.moved_at = not self.overview, self.now
        if self.overview:
            self.before_overview, self.focus = self.focus, None
        else:
            self.focus = None if self.tuna else self.before_overview

    def click(self, x, y):
        left, top, width, height = self.BAR["a11y"]
        if self.indicator() and left <= x < left + width and top <= y < top + height:
            self.menu = True

    def frame(self, path):
        self.cmd("screendump", filename=path, format="png")

    def cmd(self, name, **args):
        if name == "screendump":
            self.now += self.capture
            Path(args["filename"]).touch()
            return
        for event in args["events"]:
            if event["type"] == "key":
                key, down = event["data"]["key"]["data"], event["data"]["down"]
                if self.broken == "key fails" and down:
                    self.held.add(key)
                    raise RuntimeError("QMP hiccup")
                (self.held.add if down else self.held.discard)(key)
                if key == "meta_l" and not down and self.broken != "super does nothing":
                    self.toggle()

    def animations_enabled(self):
        """org.gnome.Shell.Introspect's AnimationsEnabled."""
        return (self.settings["enable-animations"] == "true" and self.broken != "animations off"
                and (self.tuna or not self.software))

    def progress(self):
        """0 at the desktop, 1 in the overview."""
        snaps = {"never animates": True, "reduce animates": False}.get(
            self.broken, self.settings["reduced-motion"] == "reduce" and (self.tuna or self.broken == "reduce snaps"))
        animated = self.animations_enabled() and not snaps
        share = min(1.0, (self.now - self.moved_at) / 0.25) if animated else 1.0
        return share if self.overview else 1 - share

    def lit(self):
        if self.focus is None or self.broken == "no fill":
            return ()
        timeout = int(self.settings["keyboard-focus-visible-timeout"])
        clears = {"never clears": False, "clears at 0": True}.get(self.broken, self.tuna and timeout > 0)
        if clears and self.now - self.lit_at > (timeout or 2):
            return ()
        return (self.focus, "end") if self.broken == "two lit" else (self.focus,)

    def chrome_lag(self):
        """Whether the separate shell-gtk process still holds the prior
        visibility of its small search/dash chrome briefly after the switch."""
        return self.tuna and self.skew > 0 and self.now - self.moved_at < self.skew

    def read_ppm(self, _path):
        chrome = (not self.overview) if self.chrome_lag() else self.overview
        return self.screen(90 + int(100 * self.progress()), self.lit(), chrome)

    @classmethod
    @functools.lru_cache(maxsize=64)
    def screen(cls, body, lit, chrome=False):
        pixels = bytearray(bytes((body,)) * (WIDTH * HEIGHT * 3))
        pixels[:WIDTH * 32 * 3] = bytes(WIDTH * 32 * 3)
        if chrome:
            # ~3% of sampled pixels below the bar, matching search + dash.
            pixels[WIDTH * 72 * 3:WIDTH * 96 * 3] = bytes((230,)) * (WIDTH * 24 * 3)
        for name in lit:
            x, _, w, _ = cls.BAR[name]
            for row in range(3, 29):
                at = (row * WIDTH + x) * 3
                pixels[at:at + w * 3] = bytes((43,)) * (w * 3)
        return WIDTH, HEIGHT, bytes(pixels)

    # The guest probe.
    def indicator(self):
        return self.settings["always-show-universal-access-status"] == "true" and self.broken != "no indicator" \
            or self.broken == "indicator stays"

    def rows(self):
        found = [[name, False] for name in FEATURES]
        if self.tuna:
            found.insert(4, ["Read Aloud", self.settings.get("read-aloud", "true") == "true"])
            found.append(["Color Filter", False])
        found.append(["Accessibility Settings", False])
        if self.broken == "row missing":
            found.pop(3)
        if self.broken == "rows swapped":
            found[0], found[1] = found[1], found[0]
        if self.broken == "row checked":
            found[5][1] = True
        if self.broken == "extra row":
            found.insert(10, ["Something Else", False])
        return found

    def tree(self):
        self.now += 0.5
        nodes = []

        def add(depth, role, name="", extents=(0, 0, 0, 0), checked=False, focused=False):
            nodes.append({"depth": depth, "role": role, "name": name, "extents": list(extents), "checked": checked,
                          "focused": focused, "toplevel": "Top Bar" if self.tuna else "Main stage"})
        if self.client:  # fullscreen, so no top bar shows
            return {"shell": "simulated", "nodes": nodes}
        # GNOME's roles and nesting are those of tests/a11y/gnome51/*.json.
        if self.tuna:
            add(1, "frame", "Top Bar", (0, 0, WIDTH, 32))
        else:
            add(1, "window", "Main stage", (0, 0, WIDTH, HEIGHT))
            if self.overview:
                add(2, "panel", "Overview", (0, 0, WIDTH, HEIGHT))
                add(3, "panel", "", (400, 40, 300, 36))
                add(4, "text", "", (430, 46, 240, 24))
        for name, rect in self.BAR.items():
            if name == "a11y" and not self.indicator():
                continue
            focused = self.focus == name and self.broken != "no focus state"
            if self.tuna and name != "start":
                add(2, "push button", self.names[name], rect)
                add(3, "toggle button", self.names[name], [rect[0] + 1, rect[1] + 1, rect[2] - 2, rect[3] - 2],
                    focused=focused)
            else:
                add(2, "toggle button" if name == "start" else "menu", self.names[name], rect, focused=focused)
                add(3, "panel", "", rect)
                if name == "centre":
                    add(4, "label", "<clock>", rect)
                    add(5, "text", "", rect)
            if self.menu and self.tuna and name == "a11y":
                add(4, "panel")
                for row, (label, checked) in enumerate(self.rows()):
                    # Popover-relative, so the first row overlaps the top bar.
                    add(5, "button" if label.endswith("Settings") else "check box", label, (12, 4 + 26 * row, 160, 24),
                        checked)
        if self.menu and not self.tuna:
            for row, (label, checked) in enumerate(self.rows()):
                add(4, "menu item" if label.endswith("Settings") else "check menu item", "",
                    (1000, 50 + 30 * row, 200, 30), checked)
                add(5, "label", label)
                add(6, "text")
        if self.overview and self.tuna:
            nodes.append({"depth": 1, "role": "entry", "name": "Search", "extents": [400, 40, 300, 36],
                          "checked": False, "focused": False, "toplevel": "Search"})
        return {"shell": "simulated", "nodes": nodes}

    def run(self, action, *args, timeout=30):
        if action == "prefs-tree":
            if self.broken == "no tree":
                return {"gates_error": "RuntimeError: no accessibility root"}
            return self.tree()
        if action == "prefs-animations":
            if self.broken == "no introspection":
                return {"gates_error": "CalledProcessError: gdbus"}
            return {"enabled": self.animations_enabled()}
        if action == "aids-start":
            assert self.client is None
            self.client = args[0]
            if self.broken == "no client":
                return {"gates_error": "RuntimeError: the recording client never took focus fullscreen"}
            if self.broken != "client keeps focus":
                self.focus = None
            return {}
        if action == "aids-stop":
            if self.client is not None:
                assert args[0] == self.client
                self.client = None
            return {"confirmed": True}
        assert action == "prefs-settings", action
        if args[0] == "set":
            _, name, value = args
            if self.broken == "restore fails" and name == "text-scaling-factor" and value == "1.25":
                return {"gates_error": "CalledProcessError: gsettings"}
            self.settings[name] = value
            return {name: value}
        return dict(self.settings)


def member(session, out, profile, **provenance):
    with mock.patch.object(prefs, "time", session), mock.patch.object(vm_desktop_gates, "time", session):
        value = prefs.collect_reference(session, session, out, read_ppm=session.read_ppm, profile=profile,
                                        provenance={**PROVENANCE, **provenance})
    path = Path(out, "a11y-prefs", "member.json")
    assert json.loads(path.read_text()) == value
    return path


class Pair(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.directory = tempfile.TemporaryDirectory()
        cls.addClassCleanup(cls.directory.cleanup)
        cls.made = {}

    def member(self, profile, **options):
        key = json.dumps([profile, options], sort_keys=True)
        if key not in self.made:
            out = os.path.join(self.directory.name, str(len(self.made)))
            self.made[key] = member(Session(profile, **options), out, profile)
        return self.made[key]

    def compare(self, gnome=None, tuna=None):
        """`gnome` and `tuna` are Session options or a changed member's path."""
        paths = [value if isinstance(value, Path) else self.member(profile, **(value or {}))
                 for profile, value in (("gnome", gnome), ("tuna", tuna))]
        with tempfile.TemporaryDirectory() as out:
            result = prefs.compare(*paths, out)
            self.assertEqual(json.loads(Path(out, "a11y-prefs-pair.json").read_text()), result)
        return result

    def changed(self, profile, change):
        value = json.loads(self.member(profile).read_text())
        change(value)
        path = Path(self.directory.name, f"changed-{profile}.json")
        path.write_text(json.dumps(value))
        return path

    def test_the_documented_sessions_match_with_every_deviation_explained(self):
        result = self.compare()
        self.assertEqual(result["verdict"], "PASS", result)
        self.assertTrue(result["match"])
        self.assertEqual(result["explained"], [prefs.MENU_EXPLAINED, prefs.FOCUS_EXPLAINED, prefs.MOTION_EXPLAINED])
        self.assertEqual(result["differences"], [])
        self.assertEqual(result["observed"]["gnome"]["menu"]["rows"][:2], [["High Contrast", False], ["Zoom", False]])
        self.assertEqual(result["observed"]["tuna"]["focus"]["2"]["tab"],
                         {"focused": ["centre"], "onset": ["centre"], "later": []})
        animated = {"animations": True, "open": "intermediate", "close": "intermediate"}
        self.assertEqual(result["observed"]["gnome"]["motion"], {"default": animated, "reduce": animated})
        self.assertEqual(result["observed"]["tuna"]["motion"],
                         {"default": animated, "reduce": {"animations": True, "open": "none", "close": "none"}})
        self.assertEqual(result["measured"]["tuna"]["menu"]["indicator"]["names"], ["Accessibility"])
        self.assertTrue(prefs.annotation(result, True).startswith(f"::notice {TITLE}::PASS (explained: "))

    def test_two_equal_sessions_need_no_explanation(self):
        same = self.changed("tuna", lambda value: value.update(
            observed=json.loads(self.member("gnome").read_text())["observed"]))
        result = self.compare(tuna=same)
        # Tuna Desktop must apply the timeout, so equal is not enough here.
        self.assertEqual(result["verdict"], "FAIL")
        self.assertIn("2 top_bar", result["error"])

    def test_each_unexplained_difference_fails(self):
        cases = {"row missing": "menu rows", "rows swapped": "menu rows", "extra row": "menu rows",
                 "row checked": "menu rows", "wrong control": "focus 2 top_bar focused",
                 "two lit": "onset", "never clears": "focus 2 top_bar later", "clears at 0": "focus 0 top_bar later",
                 "reduce animates": "motion reduce open"}
        for broken, named in cases.items():
            with self.subTest(broken):
                result = self.compare(tuna={"broken": broken})
                self.assertEqual((result["verdict"], result["match"]), ("FAIL", False), result)
                line = prefs.annotation(result, True)
                self.assertTrue(line.startswith(f"::warning {TITLE}::FAIL"), line)
                self.assertIn(named, line)
                self.assertTrue(prefs.annotation(result, False).startswith(f"::error {TITLE}::FAIL"))

    def test_any_changed_step_on_either_member_fails(self):
        for profile in ("gnome", "tuna"):
            for part, step in prefs.STEPS:
                with self.subTest(profile=profile, part=part, step=step):
                    def change(value, part=part, step=step):
                        *parents, last = step.split()
                        at = value["observed"][part]
                        for name in parents:
                            at = at[name]
                        at[last] = "changed"
                    result = self.compare(**{profile: self.changed(profile, change)})
                    self.assertFalse(result["match"], result)

    def test_gnome_clearing_its_fill_is_not_the_explained_deviation(self):
        def change(value):
            value["observed"]["focus"]["0"]["tab"]["later"] = []
        result = self.compare(gnome=self.changed("gnome", change))
        self.assertEqual(result["verdict"], "FAIL")
        self.assertNotIn(prefs.FOCUS_EXPLAINED, result["explained"])
        self.assertEqual({row["step"] for row in result["differences"]},
                         {"2 top_bar later", "2 tab later", "0 tab later"})

    def test_a_shared_break_does_not_pass_as_parity(self):
        for broken in ("row checked", "never animates", "no fill", "reduce animates", "animations off"):
            with self.subTest(broken):
                result = self.compare({"broken": broken}, {"broken": broken})
                self.assertEqual(result["verdict"], "FAIL", result)
                self.assertTrue(result["error"])

    def test_gnome_without_hardware_rendering_leaves_motion_inconclusive(self):
        """The reference legs' plain virtio-vga: GNOME inhibits animations, so
        its snapping overview is no broken control and no difference."""
        for capture in (0.03, 0.4):
            with self.subTest(capture=capture):
                result = self.compare(gnome={"software": True, "capture": capture}, tuna={"software": True})
                self.assertEqual((result["verdict"], result["match"]), ("INCONCLUSIVE", False), result)
                self.assertIsNone(result["error"])
                self.assertEqual(result["differences"], [])
                self.assertEqual(result["inconclusive"], prefs.MOTION_INHIBITED + ": default, reduce")
                self.assertEqual(result["explained"], [prefs.MENU_EXPLAINED, prefs.FOCUS_EXPLAINED])
                self.assertIs(result["observed"]["gnome"]["motion"]["default"]["animations"], False)
                self.assertIn(prefs.MOTION_INHIBITED, prefs.annotation(result, True))

    def test_inhibited_gnome_animations_hide_no_other_failure(self):
        for broken in ("row missing", "never clears", "never animates", "reduce animates", "animations off"):
            with self.subTest(broken):
                result = self.compare(gnome={"software": True}, tuna={"broken": broken})
                self.assertEqual(result["verdict"], "FAIL", result)
                self.assertTrue(result["inconclusive"])

    def test_gnome_that_animates_nothing_with_animations_on_did_not_behave(self):
        result = self.compare(gnome={"broken": "never animates"})
        self.assertEqual(result["verdict"], "FAIL")
        self.assertIn("GNOME: motion default open is none", result["error"])

    def test_reduced_motion_is_explained_only_as_documented(self):
        # GNOME snapping too would be plain equality, with nothing to explain.
        result = self.compare(gnome={"broken": "reduce snaps"})
        self.assertEqual(result["verdict"], "PASS", result)
        self.assertNotIn(prefs.MOTION_EXPLAINED, result["explained"])

        def change(value):
            value["observed"]["motion"]["reduce"]["close"] = "none"
        result = self.compare(gnome=self.changed("gnome", change))
        self.assertEqual(result["verdict"], "FAIL")
        self.assertNotIn(prefs.MOTION_EXPLAINED, result["explained"])
        self.assertEqual([row["step"] for row in result["differences"]], ["reduce open"])

        def slow(value):
            value["observed"]["motion"]["reduce"]["close"] = "unresolved"
        result = self.compare(gnome=self.changed("gnome", slow))
        self.assertEqual((result["verdict"], result["differences"]), ("INCONCLUSIVE", []))
        self.assertIn(prefs.MOTION_EXPLAINED, result["explained"])

    def test_slow_captures_make_motion_inconclusive_never_a_match(self):
        for slow in ({"gnome": {"capture": 0.4}}, {"tuna": {"capture": 0.4}},
                     {"gnome": {"capture": 0.4}, "tuna": {"capture": 0.4}}):
            with self.subTest(slow):
                result = self.compare(**slow)
                self.assertEqual((result["verdict"], result["match"]), ("INCONCLUSIVE", False), result)
                self.assertIsNone(result["error"])
                self.assertIn("motion", result["inconclusive"])
                self.assertIn(f"::warning {TITLE}::INCONCLUSIVE", prefs.annotation(result, True))

    def test_two_process_surface_sync_skew_within_resolved_window_passes_while_slow_skew_fails(self):
        result = self.compare(tuna={"capture": 0.008, "skew": 0.035})
        self.assertEqual(result["verdict"], "PASS", result)
        self.assertEqual(result["observed"]["tuna"]["motion"]["reduce"],
                         {"animations": True, "open": "none", "close": "none"})
        for direction in prefs.DIRECTIONS:
            measured = result["measured"]["tuna"]["motion"]["reduce"][direction]
            self.assertTrue(measured["surface_sync_only"], measured)
            self.assertTrue(measured["between"], measured)
        slow = self.compare(tuna={"capture": 0.008, "skew": 0.20})
        self.assertEqual(slow["verdict"], "FAIL", slow)
        self.assertIn("motion reduce open is intermediate", slow["error"])
        self.assertIn("motion reduce close is intermediate", slow["error"])

    def test_inconclusive_motion_hides_no_other_failure(self):
        result = self.compare(gnome={"capture": 0.4}, tuna={"broken": "row missing"})
        self.assertEqual(result["verdict"], "FAIL")
        self.assertTrue(result["inconclusive"])

    def test_a_missing_or_incomplete_member_or_other_build_fails(self):
        missing = Path(self.directory.name, "none.json")
        self.assertIn("FileNotFoundError", self.compare(tuna=missing)["error"])
        self.assertIn("incomplete", self.compare(gnome={"broken": "no tree"})["error"])
        for field in ("commit", "base_image"):
            other = self.changed("tuna", lambda value, field=field: value["provenance"].update({field: "other"}))
            result = self.compare(tuna=other)
            self.assertFalse(result["match"])
            self.assertIn(field, result["error"])
        partial = self.changed("tuna", lambda value: value["observed"]["motion"].pop("reduce"))
        self.assertFalse(self.compare(tuna=partial)["match"])
        self.assertIn("not the gnome member", self.compare(gnome=self.member("tuna"))["error"])

    def cli(self, tuna, *flags):
        with tempfile.TemporaryDirectory() as out:
            stdout = io.StringIO()
            with mock.patch.dict(os.environ, {"GITHUB_ACTIONS": "true"}), contextlib.redirect_stdout(stdout):
                status = prefs.main(["compare", "--gnome", str(self.member("gnome")), "--tuna", str(tuna),
                                     "--out", out, *flags])
            self.assertTrue(Path(out, "a11y-prefs-pair.json").is_file())
        return status, stdout.getvalue()

    def test_report_only_prints_the_verdict_and_exits_zero(self):
        for tuna, status, level, verdict in (
                (self.member("tuna"), 0, "notice", "PASS"),
                (self.member("tuna", broken="row missing"), 1, "error", "FAIL"),
                (self.member("tuna", capture=0.4), 1, "error", "INCONCLUSIVE"),
                (Path("/nonexistent"), 1, "error", "FAIL")):
            with self.subTest(verdict=verdict, tuna=str(tuna)):
                code, text = self.cli(tuna)
                self.assertEqual(code, status)
                self.assertIn(f"::{level} {TITLE}::{verdict}", text)
                code, text = self.cli(tuna, "--report-only")
                self.assertEqual(code, 0)
                self.assertIn(f"::{'notice' if status == 0 else 'warning'} {TITLE}::{verdict}", text)


class Captures(unittest.TestCase):
    """The committed trees of the real shells, not the simulation."""
    A11Y = ROOT / "tests" / "a11y"

    def test_the_overview_is_told_from_the_desktop_in_both_shells(self):
        for stage, is_open in (("overview", True), ("panel", False), ("quick-settings", False)):
            native = json.loads((self.A11Y / "gnome51" / f"{stage}.json").read_text())["nodes"]
            golden = [dict(zip(("role", "name"), line.split(": ", 1), strict=True), depth=1)
                      for line in (self.A11Y / f"{stage}.txt").read_text().splitlines()]
            for shell, nodes in (("gnome", native), ("tuna", golden)):
                with self.subTest(shell=shell, stage=stage):
                    self.assertIs(prefs.overview_open(nodes), is_open)

    def test_the_simulated_gnome_has_the_captured_controls_and_text_nodes(self):
        def shape(nodes):
            """Each top bar control, and each text node with its parent's role."""
            found = []
            for index, node in enumerate(nodes):
                if node["role"] == "text":
                    found.append((next(up["role"] for up in reversed(nodes[:index]) if up["depth"] < node["depth"]),
                                  "text"))
                elif node["role"] in ("menu", "toggle button") and node["name"] != "Show Apps":
                    found.append((node["role"], node["name"]))
            return found
        for stage in ("panel", "overview"):
            with self.subTest(stage):
                session = Session("gnome")
                session.overview = stage == "overview"
                native = json.loads((self.A11Y / "gnome51" / f"{stage}.json").read_text())["nodes"]
                self.assertEqual(shape(session.tree()["nodes"]), shape(native))


class Collect(unittest.TestCase):
    def collect(self, session, profile):
        with tempfile.TemporaryDirectory() as out:
            value = json.loads(member(session, out, profile).read_text())
            self.files = {path.name for path in Path(out, "a11y-prefs").iterdir()}
        return value

    def assertPutBack(self, session):
        self.assertEqual(session.settings, session.original)
        self.assertEqual((session.menu, session.focus, session.overview, session.held, session.client),
                         (False, None, False, set(), None))

    def test_a_working_session_is_complete_and_put_back(self):
        for profile in ("gnome", "tuna"):
            with self.subTest(profile):
                session = Session(profile)
                value = self.collect(session, profile)
                self.assertTrue(value["complete"], value["error"])
                self.assertEqual(value["provenance"], PROVENANCE)
                self.assertPutBack(session)
                self.assertIn("menu.png", self.files)
                self.assertIn("focus-2-tab-later.png", self.files)
                self.assertIn("motion-default-open-intermediate.png", self.files)
                self.assertEqual("motion-reduce-open-intermediate.png" in self.files, profile == "gnome")
                self.assertFalse([name for name in self.files if name.endswith(".ppm")])

    def test_a_client_window_takes_the_keyboard_gnomes_escape_and_overview_keep(self):
        for profile, way in (("gnome", "client window"), ("tuna", "escape")):
            with self.subTest(profile):
                session = Session(profile)
                value = self.collect(session, profile)
                self.assertTrue(value["complete"], value["error"])
                self.assertEqual(value["measured"]["focus"]["left_by"], [way, way])
                self.assertPutBack(session)

    def test_a_top_bar_that_cannot_be_left_is_recorded_and_the_client_closed(self):
        for broken, named in (("no client", "never took focus"), ("client keeps focus", "kept the keyboard")):
            with self.subTest(broken):
                session = Session("gnome", broken=broken)
                value = self.collect(session, "gnome")
                self.assertFalse(value["complete"])
                self.assertIn(named, value["observed"] and value["error"])
                self.assertNotIn("0", value["observed"]["focus"])
                self.assertIsNone(session.client)

    def test_a_broken_step_is_recorded_incomplete_and_everything_put_back(self):
        for broken in ("no indicator", "indicator stays", "no focus state", "super does nothing", "key fails",
                       "no introspection"):
            for profile in ("gnome", "tuna"):
                with self.subTest(broken=broken, profile=profile):
                    session = Session(profile, broken=broken)
                    value = self.collect(session, profile)
                    self.assertFalse(value["complete"])
                    self.assertTrue(value["error"])
                    if broken == "no focus state":
                        session.focus = None  # AT-SPI hides it, so the lane cannot know to leave
                    self.assertPutBack(session)

    def test_an_error_at_any_guest_or_qmp_call_never_raises_and_restores(self):
        counting = Session("tuna")
        calls = []
        for name in ("run", "keys", "click", "cmd"):
            original = getattr(counting, name)
            setattr(counting, name, lambda *a, _f=original, **k: (calls.append(1), _f(*a, **k))[1])
        self.collect(counting, "tuna")
        for at in range(2, len(calls), max(1, len(calls) // 40)):
            session, count = Session("tuna"), [0]
            for name in ("run", "keys", "click", "cmd"):
                def failing(*args, _f=getattr(session, name), at=at, count=count, **kwargs):
                    count[0] += 1
                    if count[0] == at:
                        raise OSError("transport hiccup")
                    return _f(*args, **kwargs)
                setattr(session, name, failing)
            with self.subTest(at=at):
                value = self.collect(session, "tuna")
                self.assertFalse(value["complete"])
                self.assertIn("transport hiccup", value["error"])
                if "not restored" not in value["error"]:
                    self.assertPutBack(session)

    def test_a_failed_restore_makes_the_member_incomplete(self):
        for broken in ("restore fails", "menu stays"):
            with self.subTest(broken):
                session = Session("tuna", broken=broken)
                value = self.collect(session, "tuna")
                self.assertFalse(value["complete"])
                self.assertIn("not restored", value["error"])
        self.assertEqual(session.settings, session.original)


class Probe(unittest.TestCase):
    def setUp(self):
        loader = importlib.machinery.SourceFileLoader("tuna_vm_a11y_prefs_guest", str(GUEST))
        self.guest = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
        loader.exec_module(self.guest)

    def test_only_the_fixed_keys_and_values_are_written(self):
        self.assertEqual(set(self.guest.SETTINGS), set(prefs.BASELINE))
        with mock.patch.object(self.guest.AIDS, "call_user", return_value="'reduce'") as call:
            self.assertEqual(self.guest.settings("set", "reduced-motion", "reduce"), {"reduced-motion": "reduce"})
            call.assert_any_call("gsettings", "set", "org.gnome.desktop.a11y.interface", "reduced-motion", "reduce")
            call.reset_mock()
            for args in (("set",), ("set", "reduced-motion", "none"), ("set", "enable-animations", "1"),
                         ("set", "text-scaling-factor", "9e9"), ("set", "keyboard-focus-visible-timeout", "2\n"),
                         ("set", "gtk-theme", "true"), ("get", "x"), ("reset",)):
                with self.subTest(args), self.assertRaises(ValueError):
                    self.guest.settings(*args)
            call.assert_not_called()

    def test_every_value_the_lane_sets_is_accepted(self):
        for name, value in [*prefs.BASELINE.items(), ("always-show-universal-access-status", "true"),
                            *(("keyboard-focus-visible-timeout", value) for value in prefs.TIMEOUTS),
                            *(("reduced-motion", value) for value in prefs.MOTIONS.values())]:
            self.assertTrue(self.guest.SETTINGS[name][2].fullmatch(value), (name, value))

    def test_effective_animations_are_read_from_the_shells_introspection(self):
        for printed, enabled in (("(<true>,)", True), ("(<false>,)", False)):
            with self.subTest(printed), \
                    mock.patch.object(self.guest.AIDS, "call_user", return_value=printed) as call:
                self.assertEqual(self.guest.animations(), {"enabled": enabled})
            call.assert_called_once_with(
                "gdbus", "call", "--session", "--dest", "org.gnome.Shell.Introspect",
                "--object-path", "/org/gnome/Shell/Introspect", "--method", "org.freedesktop.DBus.Properties.Get",
                "org.gnome.Shell.Introspect", "AnimationsEnabled")
        with mock.patch.object(self.guest.AIDS, "call_user", return_value="()"), self.assertRaises(RuntimeError):
            self.guest.animations()

    def test_the_tree_is_the_one_session_shells(self):
        done = mock.Mock(stdout='{"nodes": [], "visited": 1}')
        with mock.patch.object(self.guest, "shells", return_value=[(77, "gnome-shell")]), \
                mock.patch.object(self.guest.AIDS, "user_command", side_effect=lambda *a: list(a)), \
                mock.patch.object(self.guest.subprocess, "run", return_value=done) as run:
            self.assertEqual(self.guest.tree()["shell"], "gnome-shell")
        self.assertEqual(run.call_args.args[0][1:], [self.guest.WALKER, "--a11y-dump-all", "77"])
        with mock.patch.object(self.guest, "shells", return_value=[]), self.assertRaises(RuntimeError):
            self.guest.tree()


class Wiring(unittest.TestCase):
    def test_the_agent_runs_the_probe_itself(self):
        actor = vm_guest_agent.GuestAgent.__new__(vm_guest_agent.GuestAgent)
        actor.poisoned, actor.pending_guest_pid, actor.guest_exec_state = False, None, "none"
        started = []

        def command(name, **kwargs):
            if name == "guest-exec":
                started.append((kwargs["path"], kwargs["arg"]))
                return {"pid": 5}
            return {"exited": True, "exitcode": 0, "out-data": "e30="}
        with mock.patch.object(actor, "command", side_effect=command):
            actor.run("prefs-settings", "get")
        self.assertEqual(started, [("/usr/libexec/tuna-vm-a11y-prefs", ["prefs-settings", "get"])])

    def test_the_reference_image_lane_and_ci_carry_the_comparison(self):
        lane = (ROOT / "scripts" / "tuna-vm-lane").read_text()
        self.assertRegex(lane, r"(?s)def native_reference_lane.*from vm_input_aids import collect_reference.*"
                               r"from vm_a11y_prefs import collect_reference.*\"quit\"")
        image = (GUEST.parent / "Containerfile.reference").read_text()
        for name in ("tuna-vm-a11y-prefs", "tuna-vm-desktop-gates", "tuna-vm-input-aids"):
            self.assertIn(f"COPY --chmod=0755 packaging/marlin/vm-lane/{name} /usr/libexec/{name}\n", image)
        self.assertNotIn("tuna-vm-a11y-prefs", (GUEST.parent / "Containerfile").read_text())
        self.assertTrue(os.access(GUEST, os.X_OK))
        ci = (ROOT / ".github" / "workflows" / "ci.yml").read_text()
        self.assertIn(" python3 scripts/tests/test_vm_a11y_prefs.py\n", ci)
        self.assertRegex(ci, r"if: \$\{\{ !cancelled\(\) \}\}\n\s+run: >-\n\s+"
                             r"python3 scripts/lib/vm_a11y_prefs\.py compare --report-only\s+"
                             r"--gnome native-reference-in/gnome/a11y-prefs/member\.json\s+"
                             r"--tuna native-reference-in/tuna/a11y-prefs/member\.json\s+"
                             r"--out native-reference-context\n")

    def test_the_reference_fixture_forces_tunas_animations(self):
        # Both members render in software, where Tuna too would turn its
        # animations off and the pair would FAIL on motion (#1542).
        image = (GUEST.parent / "Containerfile.reference").read_text()
        # It compares the GTK shell, which the package no longer starts by default.
        self.assertRegex(image, r"printf '%s\\n' TUNA_FORCE_ANIMATIONS=1 "
                                r"TUNA_SHELL_BIN=/usr/bin/tuna-shell-gtk \\\n\s+"
                                r"> /usr/lib/environment\.d/90-tuna-vm-reference\.conf")

    def test_the_ledger_row_stays_partial_and_cites_no_pair_run(self):
        row = (ROOT / "docs" / "parity" / "P-A11Y-05.md").read_text()
        self.assertIn("**Status:** partial", row)
        self.assertIn("a11y-prefs-pair.json", row)


class MotionResultTests(unittest.TestCase):
    @staticmethod
    def _samples(body, chrome=False, extra_rows=0):
        width, height = WIDTH, HEIGHT
        pixels = bytearray(bytes((body,)) * (width * height * 3))
        if chrome:
            pixels[width * 72 * 3:width * 96 * 3] = bytes((230,)) * (width * 24 * 3)
        if extra_rows:
            pixels[width * 120 * 3:width * (120 + extra_rows) * 3] = bytes((230,)) * (width * extra_rows * 3)
        return prefs.sampled((width, height, bytes(pixels)))

    def test_sub_frame_surface_sync_skew_is_none(self):
        start = self._samples(90, chrome=False)
        end = self._samples(190, chrome=True)
        snapped_no_chrome = self._samples(190, chrome=False)
        frames = [
            (0.008, 0.014, snapped_no_chrome),
            (0.014, 0.020, snapped_no_chrome),
            (0.020, 0.026, snapped_no_chrome),
            (0.028, 0.036, end),
            (0.036, 0.042, end),
        ]
        result, intermediate, measured = prefs.motion_result(frames, start, end, 0.0)
        self.assertEqual(result, "none")
        self.assertIsNone(intermediate)
        self.assertTrue(measured["surface_sync_only"])
        self.assertEqual(len(measured["between"]), 3)
        self.assertEqual(measured["change_seconds"], 0.036)

    def test_start_before_surface_sync_skew_is_none(self):
        start = self._samples(90, chrome=False)
        end = self._samples(190, chrome=True)
        snapped_no_chrome = self._samples(190, chrome=False)
        frames = [
            (0.004, 0.010, start),
            (0.010, 0.018, snapped_no_chrome),
            (0.022, 0.030, end),
        ]
        result, intermediate, measured = prefs.motion_result(frames, start, end, 0.0)
        self.assertEqual(result, "none")
        self.assertIsNone(intermediate)
        self.assertTrue(measured["surface_sync_only"])
        self.assertEqual(len(measured["between"]), 1)
        self.assertEqual(measured["change_seconds"], 0.026)

    def test_slow_surface_fade_past_resolved_seconds_is_intermediate(self):
        start = self._samples(190, chrome=True)
        end = self._samples(90, chrome=False)
        snapped_with_chrome = self._samples(90, chrome=True)
        frames = [
            (0.01, 0.02, snapped_with_chrome),
            (0.18, 0.19, snapped_with_chrome),
            (0.20, 0.21, end),
        ]
        result, intermediate, measured = prefs.motion_result(frames, start, end, 0.0)
        self.assertEqual(result, "intermediate")
        self.assertEqual(intermediate, 0)
        self.assertFalse(measured["surface_sync_only"])

    def test_short_real_animation_within_resolved_seconds_is_intermediate(self):
        start = self._samples(90)
        end = self._samples(190)
        mid = self._samples(140)
        frames = [(0.02, 0.03, mid), (0.08, 0.09, end)]
        result, intermediate, measured = prefs.motion_result(frames, start, end, 0.0)
        self.assertEqual(result, "intermediate")
        self.assertEqual(intermediate, 0)
        self.assertFalse(measured["surface_sync_only"])

    def test_large_partial_area_within_resolved_seconds_is_intermediate(self):
        start = self._samples(90)
        end = self._samples(190, chrome=True)
        # 12% of sampled rows differ from end: exceeds chrome surface-sync share.
        partial = self._samples(190, chrome=False, extra_rows=90)
        frames = [(0.01, 0.02, partial), (0.03, 0.04, end)]
        result, intermediate, measured = prefs.motion_result(frames, start, end, 0.0)
        self.assertEqual(result, "intermediate")
        self.assertEqual(intermediate, 0)
        self.assertFalse(measured["surface_sync_only"])

    def test_flicker_back_to_start_is_intermediate(self):
        start = self._samples(90, chrome=False)
        end = self._samples(190, chrome=True)
        snapped_no_chrome = self._samples(190, chrome=False)
        frames = [(0.01, 0.02, snapped_no_chrome), (0.02, 0.03, start), (0.03, 0.04, end)]
        result, intermediate, measured = prefs.motion_result(frames, start, end, 0.0)
        self.assertEqual(result, "intermediate")
        self.assertEqual(intermediate, 0)
        self.assertFalse(measured["surface_sync_only"])

    def test_end_before_between_is_intermediate(self):
        start = self._samples(90, chrome=False)
        end = self._samples(190, chrome=True)
        snapped_no_chrome = self._samples(190, chrome=False)
        cases = (
            ("end_first", [(0.01, 0.02, end), (0.02, 0.03, snapped_no_chrome), (0.03, 0.04, end)], 1),
            ("start_then_end",
             [(0.01, 0.02, start), (0.02, 0.03, end), (0.03, 0.04, snapped_no_chrome), (0.04, 0.05, end)], 2),
        )
        for name, frames, expected_index in cases:
            with self.subTest(name):
                result, intermediate, measured = prefs.motion_result(frames, start, end, 0.0)
                self.assertEqual(result, "intermediate")
                self.assertEqual(intermediate, expected_index)
                self.assertFalse(measured["surface_sync_only"])

    def test_flicker_through_end_between_skew_frames_is_intermediate(self):
        start = self._samples(90, chrome=False)
        end = self._samples(190, chrome=True)
        snapped_no_chrome = self._samples(190, chrome=False)
        frames = [
            (0.01, 0.02, snapped_no_chrome),
            (0.02, 0.03, end),
            (0.03, 0.04, snapped_no_chrome),
            (0.04, 0.05, end),
        ]
        result, intermediate, measured = prefs.motion_result(frames, start, end, 0.0)
        self.assertEqual(result, "intermediate")
        self.assertEqual(intermediate, 0)
        self.assertFalse(measured["surface_sync_only"])

    def test_stuck_between_is_intermediate(self):
        start = self._samples(90, chrome=False)
        end = self._samples(190, chrome=True)
        snapped_no_chrome = self._samples(190, chrome=False)
        frames = [(0.01, 0.02, snapped_no_chrome), (0.02, 0.03, snapped_no_chrome)]
        result, intermediate, measured = prefs.motion_result(frames, start, end, 0.0)
        self.assertEqual(result, "intermediate")
        self.assertEqual(intermediate, 0)
        self.assertFalse(measured["surface_sync_only"])


if __name__ == "__main__":
    unittest.main()
