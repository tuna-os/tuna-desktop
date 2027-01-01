"""GeoClue fixture observation after the packaged daemon's idle exit (#3290).

GeoClue 2.8 quits after 60 s without clients ("Exit after T seconds of
inactivity ... Default: 60"). The web leg prepares the static source, then
spends many minutes in the web applications before the automatic-timezone
stage observes the fixture, so the daemon has long since exited cleanly. The
observer must start the packaged unit again over the unchanged owned inputs,
and must not hide a crash or a changed input.
"""
import importlib.util
from pathlib import Path
import subprocess
import unittest
from unittest import mock


SOURCE = (Path(__file__).resolve().parents[2] / "packaging" / "marlin"
          / "vm-lane" / "core-apps" / "geoclue_fixture.py")
SPEC = importlib.util.spec_from_file_location("geoclue_fixture_controls", SOURCE)
FIXTURE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(FIXTURE)

IDLE_EXIT = {"ActiveState": "inactive", "SubState": "dead", "Result": "success",
             "ExecMainCode": "1", "ExecMainStatus": "0"}
ACTIVE = {"ActiveState": "active", "SubState": "running", "Result": "success",
          "ExecMainCode": "0", "ExecMainStatus": "0"}
CRASHED = {"ActiveState": "failed", "SubState": "failed", "Result": "exit-code",
           "ExecMainCode": "1", "ExecMainStatus": "1"}
KILLED = {"ActiveState": "inactive", "SubState": "dead", "Result": "success",
          "ExecMainCode": "2", "ExecMainStatus": "11"}
# systemd unloaded the inactive unit and lost how it exited.
UNLOADED = {"ActiveState": "inactive", "SubState": "dead", "Result": "success",
            "ExecMainCode": "0", "ExecMainStatus": "0"}


class FakeSession:
    """The unit's state before and after `systemctl start`; no real commands."""

    def __init__(self, unit):
        self.unit = dict(unit)
        self.conf_path = Path("/nonexistent/99-tuna-static-test.conf")
        self.commands = []
        self.receipt = {"commands": self.commands}
        self.started = False

    def run(self, argv, timeout=10):
        self.commands.append(list(argv))
        if argv[:2] == ["systemctl", "show"]:
            return subprocess.CompletedProcess(argv, 0, "".join(
                f"{key}={value}\n" for key, value in self.unit.items()), "")
        if argv == ["systemctl", "start", "geoclue.service"]:
            self.started = True
            self.unit = dict(ACTIVE)
            return subprocess.CompletedProcess(argv, 0, "", "")
        raise AssertionError(f"unexpected command: {argv}")


class ObserveAfterIdleExit(unittest.TestCase):
    def observe(self, unit, owned=None):
        session = FakeSession(unit)
        state = {"phase": "prepared", "original": {"marker": "original"}}
        session.load = lambda: state

        def verify(seen, current_state):
            self.assertIs(seen, session)
            self.assertIs(current_state, state)
            if not seen.unit["ActiveState"] == "active":
                raise RuntimeError("actual packaged GeoClue service is not active")
            return {"service": {"active": True}}

        class Context:
            def __enter__(inner):
                return session

            def __exit__(inner, *_):
                return False
        patches = [
            mock.patch.object(FIXTURE, "_Session", lambda *_: Context()),
            mock.patch.object(FIXTURE, "_verify_prepared", verify),
            mock.patch.object(FIXTURE, "_owned_file", owned or (lambda *a, **k: None)),
        ]
        for patch in patches:
            patch.start()
            self.addCleanup(patch.stop)
        return session, FIXTURE.observe(object())

    def test_clean_idle_exit_restarts_the_packaged_unit_over_the_owned_inputs(self):
        session, receipt = self.observe(IDLE_EXIT)
        self.assertTrue(session.started)
        self.assertTrue(receipt["prepared"])
        self.assertEqual(receipt["reactivated_after_idle_exit"]["before"], IDLE_EXIT)
        self.assertEqual(receipt["original"], {"marker": "original"})

    def test_exit_history_lost_to_unloading_still_restarts_a_prepared_unit(self):
        session, receipt = self.observe(UNLOADED)
        self.assertTrue(session.started)
        self.assertEqual(receipt["reactivated_after_idle_exit"]["before"], UNLOADED)

    def test_running_unit_is_not_restarted(self):
        session, receipt = self.observe(ACTIVE)
        self.assertFalse(session.started)
        self.assertNotIn("reactivated_after_idle_exit", receipt)

    def test_crash_is_not_hidden_by_a_restart(self):
        for unit in (CRASHED, KILLED):
            with self.subTest(unit=unit):
                with self.assertRaises(FIXTURE.FixtureError) as caught:
                    self.observe(unit)
                self.assertIn("not active", str(caught.exception))
                self.assertNotIn(["systemctl", "start", "geoclue.service"],
                                 caught.exception.receipt["commands"])

    def test_changed_owned_input_blocks_the_restart(self):
        def changed(*_, **__):
            raise RuntimeError("owned GeoClue fixture input changed; refusing overwrite")
        with self.assertRaises(FIXTURE.FixtureError) as caught:
            self.observe(IDLE_EXIT, owned=changed)
        self.assertNotIn(["systemctl", "start", "geoclue.service"],
                         caught.exception.receipt["commands"])


if __name__ == "__main__":
    unittest.main()
