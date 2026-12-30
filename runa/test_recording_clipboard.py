#!/usr/bin/env python3
"""What runa/recording says when the finished recording is not found on the clipboard."""
import unittest

from recording_clipboard import WANTED, why_missing


class WhyMissing(unittest.TestCase):
    def test_a_window_without_the_keyboard_read_nothing(self):
        said = why_missing(False, set(), None)
        self.assertIn("never got the keyboard", said)
        self.assertNotIn("clipboard missing", said)

    def test_what_the_clipboard_offered_instead_is_named(self):
        said = why_missing(True, {"text/plain", "image/png"}, None)
        self.assertIn("clipboard missing", said)
        self.assertIn("image/png, text/plain", said)

    def test_an_empty_clipboard_is_said_to_be_empty(self):
        self.assertIn("it offered nothing", why_missing(True, set(), None))

    def test_a_read_that_failed_is_not_a_missing_format(self):
        said = why_missing(True, set(WANTED), "text/uri-list: broken pipe")
        self.assertNotIn("clipboard missing", said)
        self.assertIn("text/uri-list: broken pipe", said)

    def test_a_read_that_never_answered(self):
        self.assertIn("did not finish", why_missing(True, set(WANTED), None))


if __name__ == "__main__":
    unittest.main()
