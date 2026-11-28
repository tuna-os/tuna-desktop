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


class DialogTabFocus(unittest.TestCase):
    """Run 46182010858: Display Line Numbers sat below the Preferences viewport."""

    STOPS = [[0, 0, 1, 0], [0, 0, 1, 1], [0, 0, 1, 2, 0]]

    def rig(self, dialog=True, lag=0):
        desktop = Desktop([])
        state = {'at': 0, 'shown': 0, 'pending': 0, 'keys': []}
        names = ['Close', 'Font', 'Display Line Numbers']

        def tree(actor):
            # A lagging read still shows focus where it was before the Tab.
            if state['pending']:
                state['pending'] -= 1
            else:
                state['shown'] = state['at']
            nodes = [dict(node('Text Editor', 'frame', [0]), focused=False)]
            if dialog:
                nodes.append(dict(node('Preferences', 'dialog', [0, 0, 1]), focused=False))
                for index, (path, name) in enumerate(zip(self.STOPS, names)):
                    nodes.append(dict(node(name, 'switch' if index == 2 else 'button', path),
                                      focused=index == state['shown']))
            else:
                nodes.append(dict(node('Document', 'text', [0, 1]), focused=True))
            return {'nodes': nodes}

        def keys(*chord):
            state['keys'].append(chord)
            state['at'] = (state['at'] + 1) % len(self.STOPS)
            state['pending'] = lag

        def await_state(label, read, predicate, timeout=10):
            for _ in range(12):
                observed = read()
                if predicate(observed):
                    return observed
            raise TimeoutError(label)
        desktop.tree, desktop.keys, desktop.await_state = tree, keys, await_state
        return desktop, state

    def focus(self, desktop):
        return core_apps_data.focus_in_dialog(
            desktop, {'id': 'org.gnome.TextEditor'}, 'Preferences', 'line-numbers',
            lambda n: n['name'] == 'Display Line Numbers' and n['role'] == 'switch')

    def test_tabs_until_the_row_has_focus(self):
        desktop, state = self.rig()
        self.focus(desktop)
        self.assertEqual(state['keys'], [('tab',), ('tab',)])

    def test_a_lagging_read_never_skips_a_stop(self):
        desktop, state = self.rig(lag=2)
        self.focus(desktop)
        self.assertEqual(state['keys'], [('tab',), ('tab',)])

    def test_no_tab_reaches_the_window_without_the_dialog(self):
        desktop, state = self.rig(dialog=False)
        with self.assertRaises(TimeoutError):
            self.focus(desktop)
        self.assertEqual(state['keys'], [])


if __name__ == '__main__':
    unittest.main()
