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
