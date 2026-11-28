"""press() control matching in the data leg: a GtkMenuButton and the toggle
button inside it share one name and resolve to the inner toggle, the one with
an accessible action; genuinely distinct duplicates still fail.
Helper-validator controls only.
"""
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'scripts' / 'lib'))
import core_apps_data


def node(name, role, path):
    return {'name': name, 'role': role, 'path': list(path), 'showing': True, 'sensitive': True}


class Desktop:
    def __init__(self, nodes):
        self.nodes = nodes
        self.pressed = []

    def tree(self, actor):
        return {'nodes': self.nodes}

    def press(self, actor, name, role=None):
        self.pressed.append((name, role))
        return {'pressed': name}


class MenuButtonProxy(unittest.TestCase):
    def test_menu_button_and_its_toggle_press_the_toggle(self):
        # Text Editor's header bar (runs 46166901130, 46173659269).
        desktop = Desktop([node('Main Menu', 'button', [0, 2, 0, 1]),
                           node('Main Menu', 'toggle button', [0, 2, 0, 1, 0])])
        core_apps_data.press(desktop, {'id': 'org.gnome.TextEditor'}, 'Main Menu')
        self.assertEqual(desktop.pressed, [('Main Menu', 'toggle button')])

    def test_distinct_duplicates_still_fail(self):
        desktop = Desktop([node('Main Menu', 'button', [0, 1]),
                           node('Main Menu', 'button', [0, 2])])
        with self.assertRaisesRegex(RuntimeError, 'not unique: 2'):
            core_apps_data.press(desktop, {'id': 'org.gnome.TextEditor'}, 'Main Menu')
        self.assertEqual(desktop.pressed, [])

    def test_plain_lookups_keep_requiring_one_match(self):
        tree = {'nodes': [node('Main Menu', 'button', [0, 1]),
                          node('Main Menu', 'toggle button', [0, 1, 0])]}
        with self.assertRaisesRegex(RuntimeError, 'not unique: 2'):
            core_apps_data.unique(tree, lambda n: n['name'] == 'Main Menu', 'control Main Menu')


if __name__ == '__main__':
    unittest.main()
