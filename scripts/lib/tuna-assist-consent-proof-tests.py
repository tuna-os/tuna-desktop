#!/usr/bin/env python3
"""G-ASSIST-VIEW's picture wait says which stage stopped (#3394)."""
import importlib.util
from pathlib import Path
import tempfile
import unittest
from unittest import mock

spec = importlib.util.spec_from_file_location(
    "consent", Path(__file__).with_name("tuna-assist-consent-proof.py"))
consent = importlib.util.module_from_spec(spec)
spec.loader.exec_module(consent)


class Side:
    """The host's client and the helper's driver, answering as told."""

    def __init__(self, colour, saved=(True, [])):
        """A list is one answer per call, the last of them from then on."""
        self.answers = {"colour": colour, "save": saved}
        self.asked = []

    def ask(self, *words):
        self.asked.append(words)
        answer = self.answers[words[0]]
        if isinstance(answer, list):
            answer = answer.pop(0) if len(answer) > 1 else answer[0]
        if isinstance(answer, Exception):
            raise answer
        return answer

    def call(self, *words):
        return ["paired"]


class Pair:
    """The wait for the first frame sees one; FAILURE is what asking for the
    frames raises after that."""

    def __init__(self, helper, failure=None):
        self.host, self.helper = Side((True, [])), helper
        self.failure, self.counted = failure, 0

    def move(self):
        pass

    def frames(self):
        self.counted += 1
        # The wait for a frame asks twice: for viewing, then for the count.
        if self.failure and self.counted > 2:
            raise self.failure
        return True, 7, 12.5


class PictureReport(unittest.TestCase):
    def failed(self, helper, failure=None):
        """The message of a picture wait that fails."""
        out = tempfile.TemporaryDirectory()
        self.addCleanup(out.cleanup)
        self.out = Path(out.name)
        proof = consent.Proof.__new__(consent.Proof)
        proof.out, proof.allow, proof.nodes = self.out, lambda *_: None, lambda: [43]
        until = consent.until
        pair = Pair(helper, failure)
        with mock.patch.object(consent, "Pair", lambda *_, **__: pair), \
                mock.patch.object(consent, "until",
                                  lambda done, what, seconds=30.0: until(done, what, 0.1)), \
                self.assertRaises(RuntimeError) as raised:
            proof.granted("indicator")
        return str(raised.exception)

    def timed_out(self, helper, failure=None):
        """The message of a picture wait that times out."""
        message = self.failed(helper, failure)
        self.assertIn("timed out waiting for indicator: the picture of the monitor", message)
        if not failure:
            self.assertIn("viewing True, 7 frames, the last 12.50 s ago", message)
        return message

    def test_no_decoded_picture(self):
        helper = Side((False, ["no picture"]), saved=(False, ["no picture"]))
        message = self.timed_out(helper)
        self.assertIn("no decoded picture (no picture)", message)
        self.assertNotIn("picture-indicator.ppm", message)

    def test_wrong_picture_is_described_and_kept(self):
        helper = Side((True, ["640", "480", "3"]))
        message = self.timed_out(helper)
        self.assertIn("the last picture is 640x480, 3/1000 magenta", message)
        self.assertIn("kept as picture-indicator.ppm", message)
        self.assertIn(("save", str(self.out / "picture-indicator.ppm")), helper.asked)

    def test_a_driver_that_fails_the_save_does_not_hide_the_timeout(self):
        helper = Side((True, ["640", "480", "3"]), saved=RuntimeError("driver ended"))
        self.assertIn("the picture could not be saved: driver ended", self.timed_out(helper))

    def test_a_driver_that_ends_on_the_first_colour_is_the_reason(self):
        helper = Side(RuntimeError("driver ended"))
        self.assertEqual(self.failed(helper), "driver ended")
        self.assertEqual([words[0] for words in helper.asked], ["colour"])

    def test_a_driver_that_ends_later_in_the_wait_is_the_reason(self):
        helper = Side([(False, ["no picture"]), RuntimeError("no answer from driver")])
        self.assertEqual(self.failed(helper), "no answer from driver")
        self.assertEqual([words[0] for words in helper.asked], ["colour", "colour"])

    def test_a_driver_that_fails_the_frames_does_not_hide_the_timeout(self):
        for failure in (RuntimeError("driver ended"), BrokenPipeError("pipe"),
                        ValueError("bad answer")):
            with self.subTest(failure=failure):
                helper = Side((True, ["640", "480", "3"]))
                message = self.timed_out(helper, failure)
                self.assertIn("the last picture is 640x480, 3/1000 magenta", message)
                self.assertIn(f"the driver stopped answering ({failure})", message)
                # A late answer to `frames` would be read as the answer to `save`.
                self.assertNotIn("save", [words[0] for words in helper.asked])

    def test_a_stopped_driver_leaves_no_unsent_words(self):
        """Python reports them at exit, after the reason the run failed."""
        driver = consent.Process(["true"], None, None)
        driver.process.wait()
        with self.assertRaises(BrokenPipeError):
            driver.ask("frames")
        driver.stop()
        self.assertTrue(driver.process.stdin.closed)


def response(*entries):
    """A Request.Response signal with one stream, as dbus-monitor prints it."""
    return ("signal time=1.0 sender=:1.5 -> destination=:1.9 serial=7 "
            "path=/org/freedesktop/portal/desktop/request/1_9/tuna_start; "
            "interface=org.freedesktop.portal.Request; member=Response\n"
            "   uint32 0\n   array [\n      dict entry(\n         string \"streams\"\n"
            "         variant             array [\n               struct {\n"
            "                  uint32 43\n                  array [\n"
            + "".join(f"""                     dict entry(
                        string "{key}"
                        variant                            struct {{
                              int32 {x}
                              int32 {y}
                           }}
                     )
""" for key, x, y in entries)
            + "                  ]\n               }\n            ]\n      )\n   ]\n")


class Control(unittest.TestCase):
    """G-ASSIST-CONTROL-CONSENT's own judgements (ADR 0030, step 2b)."""

    def test_the_stream_position_and_size_are_read_from_the_response(self):
        log = response(("position", 0, 0), ("size", 1280, 800))
        self.assertEqual(consent.stream_geometry(log), [((0, 0), (1280, 800))])

    def test_a_stream_without_them_is_reported_as_without(self):
        log = response(("size", 1280, 800))
        self.assertEqual(consent.stream_geometry(log), [(None, (1280, 800))])

    def test_another_signal_does_not_lend_a_stream_its_position(self):
        log = response() + response(("position", 5, -6)).replace("member=Response", "member=Other")
        self.assertEqual(consent.stream_geometry(log), [(None, None)])

    def proof(self, *results):
        proof = consent.Proof.__new__(consent.Proof)
        proof.host_env = {}
        answers = iter(results)
        patch = mock.patch.object(consent.subprocess, "run", lambda *_, **__: next(answers))
        patch.start()
        self.addCleanup(patch.stop)
        return proof

    @staticmethod
    def ran(code, out="", err=""):
        return consent.subprocess.CompletedProcess([], code, out, err)

    def test_the_compositors_sessions_are_its_grants(self):
        xml = '<node><interface name="a"/><node name="u2"/><node name="u7"/></node>'
        self.assertEqual(self.proof(self.ran(0, xml)).grants("RemoteDesktop"), {"u2", "u7"})

    def test_no_session_object_is_no_grant(self):
        gone = self.ran(1, err="GDBus.Error:org.freedesktop.DBus.Error.UnknownObject: no")
        self.assertEqual(self.proof(gone).grants("RemoteDesktop"), set())

    def test_a_query_that_fails_is_not_no_grant(self):
        failed = self.ran(1, err="GDBus.Error:org.freedesktop.DBus.Error.NoReply: late")
        with self.assertRaisesRegex(RuntimeError, "NoReply"):
            self.proof(failed).grants("RemoteDesktop")

    def asked(self, calls, grants):
        """ask_control of a proof whose portal log and compositor give these."""
        proof = consent.Proof.__new__(consent.Proof)
        calls, grants = iter(calls), iter(grants)
        proof.remote_calls = lambda: next(calls)
        proof.grants = lambda kind: next(grants)
        pair = mock.Mock(answered=0.0)
        pair.host.call.return_value = ["host", "requested"]
        with mock.patch.object(consent.time, "sleep", lambda _: None):
            proof.ask_control(pair, "control")

    def test_a_request_alone_asks_the_portal_for_nothing(self):
        self.asked([[], []], [set()])

    def test_a_portal_call_before_the_answer_fails(self):
        with self.assertRaisesRegex(RuntimeError, "before AnswerControl"):
            self.asked([[], ["CreateSession"]], [set()])

    def test_a_grant_before_the_answer_fails(self):
        with self.assertRaisesRegex(RuntimeError, "before AnswerControl"):
            self.asked([[], []], [{"u1"}])

    def test_an_ending_with_control_must_remove_the_control_grant_too(self):
        proof = consent.Proof.__new__(consent.Proof)
        proof.nodes = lambda: []
        proof.grants = lambda kind: {"u1"} if kind == "RemoteDesktop" else set()
        pair = mock.Mock()
        until = consent.until
        with mock.patch.object(consent, "until",
                               lambda done, what, seconds=30.0: until(done, what, 0.1)), \
                self.assertRaisesRegex(RuntimeError, "End: the node and both grants"):
            proof.withdraws("End", lambda: None, pair, control=True)


class ControlInput(unittest.TestCase):
    """G-ASSIST-CONTROL's own judgements (ADR 0030, step 3)."""

    def test_a_pixel_becomes_the_fraction_of_the_monitor(self):
        self.assertEqual(consent.fraction(0, 1280), "0")
        self.assertEqual(consent.fraction(640, 1280), "32768")
        self.assertEqual(consent.fraction(1280, 1280), "65535")

    def test_only_the_windows_motion_lines_are_positions(self):
        log = "motion 1.5 2.0\nkey press 50\nbutton press 1\nmotion 41.5 32.0\n"
        self.assertEqual(consent.motions(log), [(1.5, 2.0), (41.5, 32.0)])


class Timing(unittest.TestCase):
    """The two-second limits time the ending, not the search for its button."""

    def proof(self):
        """A proof on a clock of its own, where finding Stop Screen Sharing takes
        ten seconds and everything it removes is gone once it is pressed."""
        clock = [100.0]
        patch = mock.patch.object(consent.time, "monotonic", lambda: clock[0])
        patch.start()
        self.addCleanup(patch.stop)
        patch = mock.patch.object(consent.time, "sleep", lambda _: None)
        patch.start()
        self.addCleanup(patch.stop)
        proof = consent.Proof.__new__(consent.Proof)
        self.pressed = []

        def find():
            clock[0] += 10
            button = mock.Mock()
            button.get_action_iface.return_value.do_action.side_effect = self.pressed.append
            return button

        proof.find_stop_sharing = find
        proof.nodes = lambda: []
        return proof

    def test_the_withdrawal_is_timed_from_the_press(self):
        proof = self.proof()
        pair = mock.Mock()
        pair.host.call.return_value = ["host", "portal"]
        pair.frames.return_value = (True, 1, 0.0)
        proof.session = lambda *_: pair
        proof.indicator()
        self.assertEqual(self.pressed, [0])

    def test_the_release_is_timed_from_the_press(self):
        proof = self.proof()
        for name in ("pointer", "type_in", "hold"):
            setattr(proof, name, lambda *_: None)
        proof.controlled = lambda label: mock.Mock()
        proof.held = lambda: 0
        with mock.patch.object(consent.subprocess, "Popen", lambda *_, **__: None):
            proof.input_ended()
        self.assertEqual(self.pressed, [0])


class StageScript(unittest.TestCase):
    def test_the_picture_window_is_the_only_one_so_that_nothing_covers_it(self):
        """A second window would cascade over it and leave 18/1000 magenta (#3394)."""
        script = Path(__file__).parents[2] / "tests/portal-reference/assist-consent-run.sh"
        launched = [line for line in script.read_text().splitlines()
                    if "tuna-test-window.py" in line and not line.startswith("#")]
        self.assertEqual(len(launched), 1, launched)
        self.assertIn("'Assist View' '#ff00ff'", launched[0])


if __name__ == "__main__":
    unittest.main()
