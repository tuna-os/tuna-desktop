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
        self.answers = {"colour": colour, "save": saved}
        self.asked = []

    def ask(self, *words):
        self.asked.append(words)
        answer = self.answers[words[0]]
        if isinstance(answer, Exception):
            raise answer
        return answer

    def call(self, *words):
        return ["paired"]


class Pair:
    def __init__(self, helper):
        self.host, self.helper = Side((True, [])), helper

    def move(self):
        pass

    def frames(self):
        return True, 7, 12.5


class PictureReport(unittest.TestCase):
    def timed_out(self, helper):
        """The message of a picture wait that times out."""
        out = tempfile.TemporaryDirectory()
        self.addCleanup(out.cleanup)
        self.out = Path(out.name)
        proof = consent.Proof.__new__(consent.Proof)
        proof.out, proof.allow, proof.nodes = self.out, lambda *_: None, lambda: [43]
        until = consent.until
        with mock.patch.object(consent, "Pair", lambda *_, **__: Pair(helper)), \
                mock.patch.object(consent, "until",
                                  lambda done, what, seconds=30.0: until(done, what, 0.1)), \
                self.assertRaises(RuntimeError) as raised:
            proof.granted("indicator")
        message = str(raised.exception)
        self.assertIn("timed out waiting for indicator: the picture of the monitor", message)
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

    def test_a_driver_that_stops_answering_does_not_hide_the_timeout(self):
        helper = Side((True, ["640", "480", "3"]), saved=RuntimeError("driver ended"))
        self.assertIn("the picture could not be saved: driver ended", self.timed_out(helper))


if __name__ == "__main__":
    unittest.main()
