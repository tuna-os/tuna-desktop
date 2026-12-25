"""Harness logic of the installed keyboard input aids (V-A11Y-STICKY,
V-A11Y-SLOW, V-A11Y-BOUNCE, V-A11Y-TOGGLE, V-A11Y-MOUSEKEYS) and their paired
GNOME 51 comparison (scripts/lib/vm_input_aids.py).

The sequence runs end to end against a simulated session on a virtual clock:
once with every aid as Mutter has it, and once per missing aid, which must
fail that aid's gate and leave the others passing. The comparison is tested
on the member files those runs write.
"""
import contextlib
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
import vm_guest_agent  # noqa: E402
import vm_input_aids as aids  # noqa: E402

GUEST = ROOT / "packaging" / "marlin" / "vm-lane" / "tuna-vm-input-aids"
KEYPAD = {"kp_6": "KP_Right", "kp_5": "KP_Begin", "kp_subtract": "KP_Subtract",
          "kp_divide": "KP_Divide", "kp_add": "KP_Add"}
NUM_LOCKED = {"kp_6": "KP_6", "kp_5": "KP_5"}
# The pointer's steps while keypad 6 was held, in px, as main's run 51407449215
# (80fab760) annotated them: GNOME 51 restarts at each key autorepeat. The
# annotation's "about 17" and "about +103" are taken as exact.
GNOME_STEPS = [1, 32, 66, 100] + [1] * 17
TUNA_STEPS = [1, 1, 41, 73] + [103] * 6
PROVENANCE = {"commit": "c" * 40, "base_image": "ghcr.io/tuna-os/marlin@sha256:1"}


class Session:
    """A desktop session with a focused recording client: the QMP device, the
    guest probe and the clock in one. `broken` names one aid that does
    nothing; `compositor` is whether it publishes Tuna's state file;
    `num_lock` is whether Num Lock starts on; `steps` is how far a held
    keypad 6 moves the pointer each time."""

    def __init__(self, broken=None, compositor=True, stuck=False, num_lock=False, steps=range(4, 40, 4)):
        self.steps = steps
        self.broken, self.compositor, self.stuck = broken, compositor, stuck
        self.num_lock, self.pressed = num_lock, []
        self.now = 0.0
        self.settings = {key: "false" if key.endswith("enable") else "300" for key in aids.SETTINGS}
        self.settings["slowkeys-delay"] = "123"
        self.original = dict(self.settings)
        self.events, self.down, self.running = [], {}, False
        self.latched, self.locked, self.caps = False, False, False
        self.shift_used, self.released = False, {}
        self.button, self.pointer = 1, [0, 0]
        self.count = {key: 0 for key in ("slow_accepted", "slow_rejected", "bounce_rejected",
                                         "sticky_latches", "mouse_moves", "mouse_clicks", "bells")}

    # The lane's clock.
    def monotonic(self):
        return self.now

    def sleep(self, seconds):
        self.now += seconds

    def on(self, aid):
        return self.settings[f"{aid}-enable"] == "true" and self.broken != aid

    def mouse_keys(self):
        """Mouse Keys leaves the keypad alone while Num Lock is on."""
        return self.on("mousekeys") and not self.num_lock

    # QMP.
    def cmd(self, command, events):
        assert command == "input-send-event"
        for event in events:
            data = event["data"]
            if event["type"] == "abs":
                axis = "xy".index(data["axis"])
                self.pointer[axis] = round(data["value"] * (1280, 800)[axis] / 32767)
                if axis:
                    self.events.append({"motion": list(self.pointer)})
            else:
                (self.press if data["down"] else self.release)(data["key"]["data"])

    def press(self, key):
        self.down[key] = self.now
        self.pressed.append(key)
        if key == "num_lock":
            self.num_lock = not self.num_lock
            self.events.append({"press": "other", "shift": False, "caps": self.caps})
        elif key in KEYPAD and self.mouse_keys():
            if key == "kp_subtract":
                self.button = 3
            elif key == "kp_divide":
                self.button = 1
            elif key in ("kp_5", "kp_add"):
                for _ in range(1 if key == "kp_5" else 2):
                    self.count["mouse_clicks"] += 1
                    self.events.append({"button": self.button})
        elif key == "a" and self.on("bouncekeys") and self.now - self.released.get(key, -99) < 1:
            self.count["bounce_rejected"] += 1
            self.down[key] = None
        elif key not in ("shift", "caps_lock") and not self.on("slowkeys"):
            self.deliver(key)

    def release(self, key):
        since = self.down.pop(key)
        held = self.now - since if since is not None else 0
        if key == "shift" and self.on("stickykeys"):
            if self.locked:
                self.locked = False
            elif self.latched:
                self.latched, self.locked = False, True
            else:
                self.latched = True
                self.count["sticky_latches"] += 1
        elif key == "caps_lock":
            self.caps = not self.caps
            self.count["bells"] += self.on("togglekeys")
        elif key == "kp_6" and self.mouse_keys():
            for step in self.steps:
                self.pointer[0] += step
                self.count["mouse_moves"] += 1
                self.events.append({"motion": list(self.pointer)})
        elif self.on("slowkeys") and key != "shift":
            accepted = held >= 1
            self.count["slow_accepted" if accepted else "slow_rejected"] += 1
            if accepted:
                self.deliver(key)
        self.released[key] = self.now

    def deliver(self, key):
        shift = self.latched or self.locked
        self.latched = False
        keypad = {**KEYPAD, **NUM_LOCKED} if self.num_lock else KEYPAD
        name = keypad.get(key, key.upper() if shift != self.caps else key)
        self.events.append({"press": name, "shift": shift, "caps": self.caps})

    # The guest agent.
    def run(self, action, *args, timeout=30):
        if action == "aids-start":
            self.running = True
        elif action == "aids-stop":
            self.running = self.stuck
            return {"confirmed": not self.stuck}
        elif action == "aids-settings":
            if args[0] == "get":
                return dict(self.settings)
            self.settings[args[1]] = args[2]
            if args[1] == "stickykeys-enable":
                self.latched = self.locked = False
            return {args[1]: args[2]}
        else:
            assert action == "aids-state", action
        state = {**self.count, "sticky": self.on("stickykeys"), "slow": self.on("slowkeys"),
                 "bounce": self.on("bouncekeys"), "mouse": self.on("mousekeys"),
                 "toggle_beep": self.on("togglekeys"), "mouse_buttons_down": 0,
                 "latched": ["shift"] if self.latched else [], "locked": ["shift"] if self.locked else []}
        return json.loads(json.dumps({
            "fixture": {"alive": self.running, "active": True, "events": self.events},
            "compositor": state if self.compositor else None}))


def lifecycle(session):
    records = {}
    with tempfile.TemporaryDirectory() as out, mock.patch.object(aids, "time", session):
        try:
            aids.run(session, session, out, lambda name, ok, detail: records.__setitem__(name, (ok, detail)))
            error = None
        except RuntimeError as raised:
            error = raised
        evidence = json.loads(Path(out, "input-aids", "input-aids.json").read_text())
    return records, evidence, error


def member(session, out, profile, **provenance):
    with mock.patch.object(aids, "time", session):
        aids.collect_reference(session, session, out, profile=profile, provenance={**PROVENANCE, **provenance})
    return Path(out, "input-aids", "member.json")


class Gates(unittest.TestCase):
    def failed(self, records):
        self.assertEqual(set(records), set(aids.GATES))
        return {name for name, (ok, _) in records.items() if not ok}

    def test_every_aid_passes_and_the_settings_return(self):
        session = Session()
        records, evidence, error = lifecycle(session)
        self.assertIsNone(error)
        self.assertEqual(self.failed(records), set(), records)
        self.assertEqual(evidence["observed"], aids.EXPECTED)
        self.assertEqual(session.settings, session.original)
        self.assertFalse(session.running or session.caps or session.down)

    def test_each_missing_aid_fails_its_own_gate_only(self):
        for gate, aid in zip(aids.GATES, ("stickykeys", "slowkeys", "bouncekeys", "togglekeys", "mousekeys"),
                             strict=True):
            session = Session(broken=aid)
            with self.subTest(aid):
                records, _, error = lifecycle(session)
                self.assertIsNone(error)
                self.assertEqual(self.failed(records), {gate}, records)
                self.assertEqual(session.settings, session.original)

    def test_the_installed_gate_needs_the_compositor_state(self):
        records, _, _ = lifecycle(Session(compositor=False))
        self.assertEqual(self.failed(records), set(aids.GATES))

    def test_wrong_client_input_fails_even_when_the_counters_are_right(self):
        session = Session()
        deliver = session.deliver
        session.deliver = lambda key: (deliver(key), deliver(key)) if session.on("slowkeys") else deliver(key)
        records, _, _ = lifecycle(session)
        self.assertEqual(self.failed(records), {"V-A11Y-SLOW"})

    def test_unconfirmed_cleanup_stops_the_lifecycle(self):
        _, _, error = lifecycle(Session(stuck=True))
        self.assertIn("not retired", str(error))

    def test_a_failure_with_caps_lock_on_turns_it_off_again(self):
        session = Session()
        press, seen = session.press, []

        def failing(key):
            press(key)
            if session.caps and not seen:
                seen.append(key)
                raise RuntimeError("QMP hiccup")
        session.press = failing
        records, _, error = lifecycle(session)
        self.assertIsNone(error)
        self.assertEqual(self.failed(records), {"V-A11Y-TOGGLE"})
        self.assertEqual(seen, ["a"])
        self.assertFalse(session.caps or session.down)
        self.assertEqual(session.settings, session.original)

    def test_num_lock_on_is_turned_off_for_mouse_keys_and_back_on(self):
        session = Session(num_lock=True)
        records, evidence, error = lifecycle(session)
        self.assertIsNone(error)
        self.assertEqual(self.failed(records), set(), records)
        self.assertEqual(evidence["observed"], aids.EXPECTED)
        self.assertIs(evidence["measured"]["mousekeys"]["num_lock_was_on"], True)
        self.assertGreater(evidence["measured"]["mousekeys"]["distance_px"], 0)
        self.assertTrue(session.num_lock)
        self.assertEqual(session.pressed.count("num_lock"), 2)

    def test_num_lock_off_is_left_alone(self):
        session = Session()
        records, evidence, error = lifecycle(session)
        self.assertIsNone(error)
        self.assertEqual(self.failed(records), set(), records)
        self.assertIs(evidence["measured"]["mousekeys"]["num_lock_was_on"], False)
        self.assertFalse(session.num_lock)
        self.assertNotIn("num_lock", session.pressed)

    def test_num_lock_that_stays_on_fails_mouse_keys_by_name(self):
        session = Session(num_lock=True)
        press = session.press

        def stuck(key):
            press(key)
            session.num_lock = True
        session.press = stuck
        records, _, error = lifecycle(session)
        self.assertIsNone(error)
        self.assertEqual(self.failed(records), {"V-A11Y-MOUSEKEYS"})
        self.assertIn("Num Lock", records["V-A11Y-MOUSEKEYS"][1])
        self.assertIn("KP_6", records["V-A11Y-MOUSEKEYS"][1])
        self.assertTrue(session.num_lock)

    def test_an_unexpected_keypad_key_fails_mouse_keys_by_name(self):
        session = Session()
        with mock.patch.dict(KEYPAD, {"kp_6": "other"}):
            records, _, _ = lifecycle(session)
        self.assertEqual(self.failed(records), {"V-A11Y-MOUSEKEYS"})
        self.assertRegex(records["V-A11Y-MOUSEKEYS"][1], r"Num Lock.*\['other'\]")
        self.assertNotIn("num_lock", session.pressed)

    def test_a_failure_during_mouse_keys_turns_num_lock_back_on(self):
        # The key whose press fails, and whether the guest still got it.
        for failing, delivered in (("kp_5", True), ("num_lock", True), ("num_lock", False)):
            with self.subTest(failing=failing, delivered=delivered):
                session = Session(num_lock=True)
                press, release, seen = session.press, session.release, []

                def hiccup(key, press=press, seen=seen, failing=failing, delivered=delivered):
                    first = key == failing and not seen
                    if delivered or not first:
                        press(key)
                    if first:
                        seen.append(key)
                        raise RuntimeError("QMP hiccup")
                session.press = hiccup
                session.release = lambda key, session=session, release=release: key in session.down and release(key)
                records, _, error = lifecycle(session)
                self.assertIsNone(error)
                self.assertEqual(self.failed(records), {"V-A11Y-MOUSEKEYS"})
                self.assertIn("QMP hiccup", records["V-A11Y-MOUSEKEYS"][1])
                self.assertTrue(session.num_lock)
                self.assertFalse(session.down)
                self.assertEqual(session.settings, session.original)

    def test_a_failed_num_lock_restore_is_reported_but_hides_no_earlier_failure(self):
        for earlier in (False, True):
            with self.subTest(earlier=earlier):
                session = Session(num_lock=True)
                press = session.press

                def failing(key, session=session, press=press, earlier=earlier):
                    if key == "num_lock" and "num_lock" in session.pressed:
                        raise RuntimeError("restore failed")
                    press(key)
                    if earlier and key == "kp_5":
                        raise RuntimeError("first failure")
                session.press = failing
                release = session.release
                session.release = lambda key, session=session, release=release: key in session.down and release(key)
                records, _, _ = lifecycle(session)
                self.assertEqual(self.failed(records), {"V-A11Y-MOUSEKEYS"})
                self.assertIn("first failure" if earlier else "restore failed", records["V-A11Y-MOUSEKEYS"][1])


class Pair(unittest.TestCase):
    def compare(self, gnome, tuna, **tuna_provenance):
        with tempfile.TemporaryDirectory() as out:
            left = member(gnome, os.path.join(out, "gnome"), "gnome")
            right = member(tuna, os.path.join(out, "tuna"), "tuna", **tuna_provenance)
            result = aids.compare(left, right, os.path.join(out, "pair"))
            self.assertEqual(json.loads(Path(out, "pair", "input-aids-pair.json").read_text()), result)
        return result

    def test_equal_sessions_match_without_a_compositor_state_file(self):
        result = self.compare(Session(compositor=False), Session(compositor=False))
        self.assertTrue(result["match"], result)
        self.assertEqual(result["differences"], [])
        self.assertGreater(result["measured"]["gnome"]["mousekeys"]["distance_px"], 0)

    def pair(self, gnome=GNOME_STEPS, tuna=TUNA_STEPS, **tuna_session):
        return self.compare(Session(compositor=False, steps=gnome),
                            Session(compositor=False, steps=tuna, **tuna_session))

    def test_mutters_restart_on_autorepeat_is_an_explained_match(self):
        result = self.pair()
        self.assertTrue(result["match"], result)
        self.assertIsNone(result["error"])
        self.assertEqual([(row["aid"], row["step"]) for row in result["differences"]], [("mousekeys", "hold")])
        self.assertIn(aids.EXPLAINED, result["explained"])
        for name in ("gnome", "tuna"):
            self.assertIn(json.dumps(result["measured"][name]["mousekeys"]["path"], separators=(",", ":")),
                          result["explained"])
        self.assertEqual(aids.annotation(result, True),
                         "::notice title=P-A11Y-04 input aids pair::PASS (explained: Mutter 51 resets "
                         "Mouse Keys acceleration on key autorepeat)")

    def test_only_that_deviation_is_explained(self):
        cases = {
            "GNOME without the 1 px tail": {"gnome": [100, 66, 32, 20, 10, 5, 5, 5, 5, 5]},
            "GNOME with a ramp and a tail over 1 px": {"gnome": [1, 32, 66, 100] + [2] * 17},
            "GNOME with a tail of 4": {"gnome": [1, 32, 66, 100] + [1] * 4},
            "GNOME without a ramp": {"gnome": [100] + [1] * 17},
            "Tuna not accelerating": {"tuna": GNOME_STEPS},
            "Tuna differing in another aid": {"broken": "slowkeys"},
        }
        for name, case in cases.items():
            with self.subTest(name):
                result = self.pair(**case)
                self.assertFalse(result["match"], result)
                self.assertIsNone(result["explained"])
                self.assertIn("::warning title=P-A11Y-04 input aids pair::FAIL", aids.annotation(result, True))

    def test_any_other_differing_step_is_not_explained(self):
        with tempfile.TemporaryDirectory() as out:
            paths = [member(Session(compositor=False, steps=steps), os.path.join(out, name), name)
                     for name, steps in (("gnome", GNOME_STEPS), ("tuna", TUNA_STEPS))]
            for path in paths:
                original = path.read_text()
                changes = [(aid, step, None) for aid in aids.AIDS for step in aids.EXPECTED[aid]]
                changes += [("mousekeys", "hold", key) for key in ("keys", "right", "level", "stops")]
                for aid, step, key in changes:
                    with self.subTest(member=path.parts[-3], aid=aid, step=step, key=key):
                        value = json.loads(original)
                        seen = value["observed"][aid]
                        if key:
                            seen[step][key] = ["KP_Right"] if key == "keys" else False
                        else:
                            seen[step] = "changed"
                        path.write_text(json.dumps(value))
                        result = aids.compare(*paths, os.path.join(out, "pair"))
                        self.assertFalse(result["match"], result)
                        self.assertIsNone(result["explained"])
                path.write_text(original)

    def test_members_starting_with_different_num_lock_states_match(self):
        for gnome, tuna in ((True, False), (False, True)):
            with self.subTest(gnome=gnome):
                result = self.compare(Session(compositor=False, num_lock=gnome),
                                      Session(compositor=False, num_lock=tuna))
                self.assertTrue(result["match"], result)
                self.assertEqual([result["measured"][name]["mousekeys"]["num_lock_was_on"]
                                  for name in ("gnome", "tuna")], [gnome, tuna])

    def test_each_differing_aid_is_named(self):
        for aid in ("stickykeys", "slowkeys", "bouncekeys", "mousekeys"):
            with self.subTest(aid):
                result = self.compare(Session(compositor=False), Session(broken=aid, compositor=False))
                self.assertFalse(result["match"])
                self.assertEqual({row["aid"] for row in result["differences"]}, {aid})

    def test_a_shared_break_does_not_pass_as_parity(self):
        # Two sessions that both ignore the setting agree, but neither ran the aid.
        result = self.compare(Session(broken="slowkeys", compositor=False),
                              Session(broken="slowkeys", compositor=False))
        self.assertFalse(result["match"])
        self.assertIn("GNOME", result["error"])

    def test_members_of_different_builds_or_incomplete_ones_do_not_match(self):
        result = self.compare(Session(compositor=False), Session(compositor=False), commit="d" * 40)
        self.assertFalse(result["match"])
        self.assertIn("commit", result["error"])
        dead = Session(compositor=False)
        dead.press = mock.Mock(side_effect=RuntimeError("QMP gone"))
        result = self.compare(dead, Session(compositor=False))
        self.assertFalse(result["match"])
        self.assertIn("QMP gone", result["error"])

    def test_a_missing_member_is_a_reported_failure(self):
        with tempfile.TemporaryDirectory() as out:
            self.assertEqual(aids.main(["compare", "--gnome", f"{out}/none", "--tuna", f"{out}/none",
                                        "--out", f"{out}/pair"]), 1)
            self.assertFalse(json.loads(Path(out, "pair", "input-aids-pair.json").read_text())["match"])

    def cli(self, tuna=None, *flags, actions="true"):
        """`compare` on a working GNOME member and `tuna` (None: no file):
        its exit status, saved result, JSON line and annotation lines."""
        with tempfile.TemporaryDirectory() as out:
            left = member(Session(compositor=False), os.path.join(out, "gnome"), "gnome")
            right = member(tuna, os.path.join(out, "tuna"), "tuna") if tuna else os.path.join(out, "none")
            stdout = io.StringIO()
            with mock.patch.dict(os.environ, {"GITHUB_ACTIONS": actions}), contextlib.redirect_stdout(stdout):
                status = aids.main(["compare", "--gnome", str(left), "--tuna", str(right),
                                    "--out", os.path.join(out, "pair"), *flags])
            saved = json.loads(Path(out, "pair", "input-aids-pair.json").read_text())
        lines = stdout.getvalue().splitlines()
        printed = [json.loads(line) for line in lines if line.startswith("{")]
        self.assertEqual(len(printed), 1)
        self.paths = printed[0].pop("mousekeys", None)
        self.assertEqual(printed, [{key: saved[key] for key in ("match", "explained", "differences", "error")}])
        return status, saved, [line for line in lines if not line.startswith("{")]

    def test_report_only_annotates_a_match_as_a_notice(self):
        status, saved, notes = self.cli(Session(compositor=False), "--report-only")
        self.assertEqual((status, saved["match"]), (0, True))
        self.assertEqual(notes, ["::notice title=P-A11Y-04 input aids pair::PASS"])

    def test_report_only_warns_of_each_difference_and_exits_zero(self):
        broken = Session(broken="slowkeys", compositor=False)
        status, saved, notes = self.cli(broken, "--report-only")
        self.assertEqual((status, saved["match"]), (0, False))
        self.assertEqual(len(notes), 1)
        self.assertTrue(notes[0].startswith("::warning title=P-A11Y-04 input aids pair::FAIL"), notes)
        self.assertTrue(saved["differences"])
        for row in saved["differences"]:
            self.assertIn(f"{row['aid']} {row['step']}: GNOME {json.dumps(row['gnome'])}, "
                          f"Tuna {json.dumps(row['tuna'])}", notes[0])
        status, _, notes = self.cli(Session(broken="slowkeys", compositor=False))
        self.assertEqual(status, 1)
        self.assertTrue(notes[0].startswith("::error title=P-A11Y-04 input aids pair::FAIL"), notes)

    def test_a_missing_member_fails_only_without_report_only(self):
        for flags, status, level in ((("--report-only",), 0, "warning"), ((), 1, "error")):
            with self.subTest(flags):
                code, saved, notes = self.cli(None, *flags)
                self.assertEqual((code, saved["match"]), (status, False))
                self.assertEqual(len(notes), 1)
                self.assertTrue(notes[0].startswith(f"::{level} title=P-A11Y-04 input aids pair::FAIL"), notes)
                self.assertIn("FileNotFoundError", notes[0])

    def test_differing_mouse_keys_print_what_each_member_measured(self):
        status, saved, notes = self.cli(Session(broken="mousekeys", compositor=False), "--report-only")
        self.assertEqual(status, 0)
        measured = {name: saved["measured"][name]["mousekeys"] for name in ("gnome", "tuna")}
        self.assertEqual(self.paths, {name: {"distance_px": value["distance_px"], "path": value["path"]}
                                      for name, value in measured.items()})
        self.assertGreater(len(measured["gnome"]["path"]), 4)
        self.assertEqual(len(notes), 1)
        end = -1
        for text in ("mousekeys hold: GNOME", "mousekeys buttons: GNOME",
                     *(f"{label} {measured[name]['distance_px']} px "
                       f"{json.dumps(measured[name]['path'], separators=(',', ':'))}"
                       for label, name in (("GNOME", "gnome"), ("Tuna", "tuna")))):
            self.assertGreater(notes[0].find(text), end, text)
            end = notes[0].find(text)

    def test_mouse_keys_paths_print_only_for_their_own_hold_step(self):
        self.cli(Session(compositor=False), "--report-only")
        self.assertIsNone(self.paths)
        _, _, notes = self.cli(Session(broken="slowkeys", compositor=False), "--report-only")
        self.assertIsNone(self.paths)
        self.assertNotIn(" px ", notes[0])
        _, _, notes = self.cli(None, "--report-only")
        self.assertIsNone(self.paths)
        self.assertNotIn(" px ", notes[0])

    def test_mouse_keys_paths_print_when_both_members_miss_the_expectation(self):
        result = self.compare(Session(broken="mousekeys", compositor=False),
                              Session(broken="mousekeys", compositor=False))
        self.assertEqual(result["differences"], [])
        self.assertIn("; Mouse Keys path: GNOME 0", aids.annotation(result, True))

    def test_a_missing_mouse_keys_measurement_is_named(self):
        result = self.compare(Session(compositor=False), Session(broken="mousekeys", compositor=False))
        distance = result["measured"]["gnome"]["mousekeys"]["distance_px"]
        for measured in ({}, {"mousekeys": {"num_lock_was_on": False}}):
            with self.subTest(measured):
                result["measured"]["tuna"] = measured
                line = aids.annotation(result, True)
                self.assertIn(f"GNOME {distance} px [[", line)
                self.assertTrue(line.endswith(", Tuna not measured"), line)

    def test_long_mouse_keys_paths_do_not_cut_the_differences(self):
        result = self.compare(Session(compositor=False), Session(broken="mousekeys", compositor=False))
        short = aids.annotation(result, True).split("; Mouse Keys path:")[0]
        for value in result["measured"].values():
            value["mousekeys"]["path"] = [[200.25, 400.0]] * 500
        line = aids.annotation(result, True)
        self.assertTrue(line.startswith(short + "; Mouse Keys path:"), line)
        self.assertEqual(len(line.split("pair::")[1]), 2000)

    def test_only_github_actions_gets_an_annotation(self):
        self.assertEqual(self.cli(None, "--report-only", actions="")[2], [])

    def test_the_annotation_is_one_bounded_escaped_line(self):
        result = {"match": False, "error": "100%\r\nlost\n\n  here", "differences": []}
        self.assertEqual(aids.annotation(result, True),
                         "::warning title=P-A11Y-04 input aids pair::FAIL; 100%25 lost here")
        prefix = "::error title=P-A11Y-04 input aids pair::"
        line = aids.annotation({**result, "error": "%" * 5000}, False)
        # Cut before escaping, so no escape is split.
        self.assertEqual(line, prefix + "FAIL; " + "%25" * (2000 - len("FAIL; ")))


class Probe(unittest.TestCase):
    def setUp(self):
        loader = importlib.machinery.SourceFileLoader("tuna_vm_input_aids_guest", str(GUEST))
        self.guest = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
        loader.exec_module(self.guest)

    def test_only_the_aids_own_keys_and_values_are_written(self):
        self.assertEqual(set(self.guest.SETTINGS), set(aids.SETTINGS))
        with mock.patch.object(self.guest, "call_user", return_value="true") as call:
            self.guest.settings("set", "slowkeys-enable", "true")
            call.assert_any_call("gsettings", "set", "org.gnome.desktop.a11y.keyboard", "slowkeys-enable", "true")
            call.reset_mock()
            for args in (("set",), ("set", "slowkeys-enable", "1"), ("set", "slowkeys-delay", "true"),
                         ("set", "slowkeys-delay", "10\n"), ("set", "timeout-enable", "true"), ("reset",)):
                with self.subTest(args), self.assertRaises(ValueError):
                    self.guest.settings(*args)
            call.assert_not_called()

    def test_the_client_records_only_the_keys_the_sequence_types(self):
        self.assertEqual([self.guest.key_label(name) for name in ("a", "B", "KP_Right", "p", "Return")],
                         ["a", "B", "KP_Right", "other", "other"])
        for name in ("Shift_L", "Caps_Lock"):
            self.assertIsNone(self.guest.key_label(name))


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
            actor.run("aids-state", "ab")
        self.assertEqual(started, [("/usr/libexec/tuna-vm-input-aids", ["aids-state", "ab"])])

    def test_the_lane_images_and_ci_carry_the_gates(self):
        lane = (ROOT / "scripts" / "tuna-vm-lane").read_text()
        self.assertIn('on_tablet("input-aids"', lane)
        self.assertIn("for gate in INPUT_AID_GATES:", lane)
        self.assertRegex(lane, r"(?s)def native_reference_lane.*run_wm_reference\(.*collect_reference\(.*\"quit\"")
        for name in ("Containerfile", "Containerfile.published", "Containerfile.reference"):
            image = (GUEST.parent / name).read_text()
            self.assertRegex(image, r"COPY (--chmod=0755 )?packaging/marlin/vm-lane/tuna-vm-input-aids "
                                    r"/usr/libexec/tuna-vm-input-aids", name)
        self.assertTrue(os.access(GUEST, os.X_OK))
        ci = (ROOT / ".github" / "workflows" / "ci.yml").read_text()
        self.assertRegex(ci, r"vm_input_aids\.py compare\s+"  # blocking: no --report-only
                             r"--gnome native-reference-in/gnome/input-aids/member\.json\s+"
                             r"--tuna native-reference-in/tuna/input-aids/member\.json")
        row = (ROOT / "docs" / "parity" / "P-A11Y-04.md").read_text().splitlines()
        for gate in aids.GATES:
            self.assertIn(f"- proof:{gate}", row)


if __name__ == "__main__":
    unittest.main()
