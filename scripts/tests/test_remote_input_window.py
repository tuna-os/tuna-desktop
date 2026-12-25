"""R-EIS-TOUCH's GTK client must record the touches it is delivered (#2922).

PyGObject passes GtkEventControllerLegacy::event its GdkEvent, which is not a
GObject, as None; only the controller's current event is the real one. GTK is
stood in for here: the remote-security lane runs the real client.
"""
import json
from pathlib import Path
import runpy
import sys
import tempfile
import types
import unittest
from unittest import mock

CLIENT = Path(__file__).parents[1] / "lib" / "tuna-remote-input-window.py"


def load(output):
    gi = types.ModuleType("gi")
    gi.require_version = lambda *_: None
    gi.repository = mock.MagicMock()
    with mock.patch.dict(sys.modules, {"gi": gi, "gi.repository": gi.repository}), \
            mock.patch.object(sys, "argv", [str(CLIENT), str(output)]):
        return runpy.run_path(str(CLIENT))


class Touches(unittest.TestCase):
    def test_touch_is_read_from_the_controllers_current_event(self):
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory) / "input.json"
            client = load(output)
            event = mock.Mock()
            event.get_event_type.return_value = client["Gdk"].EventType.TOUCH_BEGIN
            event.get_position.return_value = (True, 500.0, 309.0)
            controller = mock.Mock()
            controller.get_current_event.return_value = event

            client["touch"](controller, None)

            self.assertEqual(json.loads(output.read_text())["touches"],
                             [{"type": "begin", "x": 500.0, "y": 309.0}])


if __name__ == "__main__":
    unittest.main()
