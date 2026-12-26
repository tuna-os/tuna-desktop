"""unique() control-matching regressions: a container proxy and its leaf widget
may share one name and role, which must resolve to the actionable leaf;
genuinely distinct duplicates must still fail. Helper-validator controls only.
"""
import contextlib
import gzip
import hashlib
import io
import itertools
import sqlite3
import sys
import tempfile
import threading
import time
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'scripts' / 'lib'))
from core_apps_web import unique


def node(name, role, path, showing=True):
    return {'name': name, 'role': role, 'path': list(path), 'showing': showing,
            'sensitive': True}


DIALOG = {'name': 'Preferences', 'role': 'dialog', 'path': [0], 'showing': True,
          'sensitive': True, 'bounds': [0, 0, 400, 300]}


class NestedProxyResolution(unittest.TestCase):
    def tree(self, controls):
        return {'nodes': [DIALOG] + controls}

    def test_nested_proxy_resolves_to_leaf(self):
        row = node('Group Digits', 'switch', [0, 1])
        widget = node('Group Digits', 'switch', [0, 1, 0])
        found = unique(self.tree([row, widget]),
                       lambda n: n.get('name') == 'Group Digits' and n.get('role') == 'switch',
                       'preference switch')
        self.assertEqual(found['path'], [0, 1, 0])

    def test_distinct_duplicates_still_fail(self):
        first = node('Group Digits', 'switch', [0, 1])
        second = node('Group Digits', 'switch', [0, 2])
        with self.assertRaises(RuntimeError):
            unique(self.tree([first, second]),
                   lambda n: n.get('name') == 'Group Digits' and n.get('role') == 'switch',
                   'preference switch')

    def test_absent_control_still_fails(self):
        with self.assertRaises(RuntimeError):
            unique(self.tree([]), lambda n: n.get('role') == 'switch', 'preference switch')

    def test_single_match_unchanged(self):
        only = node('Group Digits', 'switch', [0, 1, 0])
        found = unique(self.tree([only]),
                       lambda n: n.get('name') == 'Group Digits' and n.get('role') == 'switch',
                       'preference switch')
        self.assertEqual(found['path'], [0, 1, 0])

    def test_press_targets_menu_button_toggle(self):
        # Run 46173659269: a GtkMenuButton's outer button refused the
        # accessible action; its inner toggle button holds it.
        from core_apps_web import press
        outer = node('Main Menu', 'button', [0, 2, 2])
        toggle = node('Main Menu', 'toggle button', [0, 2, 2, 0])
        calls = {}

        class Desktop:
            def tree(self, actor):
                return {'nodes': [outer, toggle]}
            def press(self, actor, name, role=None):
                calls['press'] = (name, role)
        press(Desktop(), {'id': 'org.gnome.Maps'}, 'Main Menu')
        self.assertEqual(calls['press'], ('Main Menu', 'toggle button'))


class ReplaceFieldFocus(unittest.TestCase):
    """Run 44850865831: after the guest clipboard read (wl-clipboard maps its
    own toplevel for keyboard focus), clicking Epiphany's still-focused entry
    ended its focus and ctrl+a/backspace never reached it."""

    def rig(self, focused, click_blurs=False):
        entry = dict(node('Qualification payload', 'entry', [0, 1]), editable=True,
                     text='cobalt', focused=focused)
        log = []

        class Desktop:
            def tree(self, actor):
                return {'nodes': [DIALOG, dict(entry)]}

            def click_path(self, actor, path):
                log.append('click')
                entry['focused'] = not click_blurs

            def keys(self, *chord):
                log.append(chord)
                if chord == ('backspace',) and entry['focused']:
                    entry['text'] = ''

            def type_ascii(self, text):
                log.append(('type', text))

            def await_state(self, label, read, predicate, timeout=10):
                value = read()
                if not predicate(value):
                    raise TimeoutError(label)
                log.append(label)
                return value
        return Desktop(), log

    def test_focused_field_is_typed_into_without_a_click(self):
        from core_apps_web import replace_field
        desktop, log = self.rig(focused=True, click_blurs=True)
        replace_field(desktop, {'id': 'org.gnome.Epiphany'}, '', 'Qualification payload')
        self.assertNotIn('click', log)
        self.assertEqual(log[0], 'actual-keyboard-field-focused')
        self.assertEqual(log[-1], 'actual-keyboard-field')

    def test_unfocused_field_is_clicked_and_must_take_focus_before_typing(self):
        from core_apps_web import replace_field
        desktop, log = self.rig(focused=False)
        replace_field(desktop, {'id': 'org.gnome.Epiphany'}, '', 'Qualification payload')
        self.assertEqual(log[:2], ['click', 'actual-keyboard-field-focused'])
        desktop, log = self.rig(focused=False, click_blurs=True)
        with self.assertRaises(TimeoutError):
            replace_field(desktop, {'id': 'org.gnome.Epiphany'}, '', 'Qualification payload')
        self.assertNotIn(('ctrl', 'a'), log)


class ClickFocusedField(unittest.TestCase):
    """#1288: a real click on the entry that already holds focus must leave
    it focused; a loss names who dropped it from the serial focus trace."""

    STALE = 'tuna-compositor: focus trace: keyboard focus stale@1\n'
    LEFT = 'tuna-ibus-bridge: text field left'
    DISABLED = 'tuna-compositor: focus trace: zwp_text_input_v3@31 disabled by its client'

    def click(self, *, focused=True, lost_from=None, gone=False, serial=True, trace=None):
        """Click once; the entry reads unfocused from the `lost_from`-th tree
        after the click on. Returns (result or error, clicks, stderr, reads)."""
        import core_apps_web
        entry = dict(node('Qualification payload', 'entry', [0, 1]), editable=True,
                     text='cobalt', focused=focused)
        clicks, reads, clock = [], [], [100.0]
        trace = [self.DISABLED, self.LEFT] if trace is None else trace
        with tempfile.TemporaryDirectory() as lane:
            log = Path(lane) / 'serial.log'
            if serial:
                log.write_text(self.STALE)

            class Desktop:
                out = Path(lane) / 'core-apps'

                def tree(self, actor):
                    if not clicks:
                        return {'nodes': [DIALOG, dict(entry)]}
                    reads.append(clock[0])
                    lost = lost_from is not None and len(reads) >= lost_from
                    if lost and gone:
                        return {'nodes': [DIALOG]}
                    return {'nodes': [DIALOG, dict(entry, focused=not lost)]}

                def click_path(self, actor, path):
                    clicks.append(path)
                    if serial:
                        with log.open('a') as stream:
                            stream.writelines('[   9.1] tuna-session[812]: \x1b[0m%s\x1b[0m\r\n' % line
                                              for line in ['unrelated journal line', *trace])

                def await_state(self, label, read, predicate, timeout=10):
                    value = read()
                    if not predicate(value):
                        raise TimeoutError(label)
                    return value

            def sleep(seconds):
                clock[0] += seconds
            stderr = io.StringIO()
            with mock.patch.object(core_apps_web.time, 'monotonic', lambda: clock[0]), \
                    mock.patch.object(core_apps_web.time, 'sleep', sleep), \
                    contextlib.redirect_stderr(stderr):
                try:
                    result = core_apps_web.click_focused_field(
                        Desktop(), {'id': 'org.gnome.Epiphany'}, 'Qualification payload')
                except RuntimeError as error:
                    result = error
        return result, clicks, stderr.getvalue(), reads

    def assert_lost(self, outcome):
        error, clicks, stderr, _ = outcome
        self.assertIsInstance(error, RuntimeError)
        self.assertIn('#1288', str(error))
        self.assertIn('lost focus', str(error))
        self.assertEqual(clicks, [[0, 1]])
        # The lane cuts a leg's cause to 500 characters; stderr is the job log.
        self.assertIn(str(error), stderr)
        return str(error)

    def test_kept_focus_passes_with_exactly_one_click(self):
        result, clicks, stderr, reads = self.click()
        self.assertEqual(clicks, [[0, 1]])
        self.assertEqual(result['path'], [0, 1])
        self.assertEqual(result['focused_reads'], len(reads))
        self.assertGreaterEqual(len(reads), 3)
        self.assertGreaterEqual(reads[-1] - reads[0], 2)
        self.assertEqual(stderr, '')

    def test_focus_lost_at_once_fails_with_the_trace_since_the_click(self):
        message = self.assert_lost(self.click(lost_from=1))
        self.assertIn(self.DISABLED + '\n' + self.LEFT, message)
        self.assertNotIn('stale@1', message)
        self.assertNotIn('unrelated', message)
        self.assertNotIn('\x1b', message)

    def test_focus_lost_on_a_later_read_fails(self):
        self.assertIn(self.DISABLED, self.assert_lost(self.click(lost_from=4)))

    def test_an_entry_gone_from_the_tree_is_not_kept_focus(self):
        self.assertIn('no longer in the tree', self.assert_lost(self.click(lost_from=2, gone=True)))

    def test_the_trace_is_bounded_to_its_last_lines(self):
        lines = ['tuna-compositor: focus trace: keyboard focus wl_surface@%d;' % n for n in range(60)]
        message = self.assert_lost(self.click(lost_from=1, trace=lines))
        self.assertEqual(message.count('focus trace: keyboard'), 40)
        self.assertNotIn('@19;', message)
        self.assertIn('@20;', message)
        self.assertIn('@59;', message)

    def test_an_unfocused_entry_is_a_precondition_error_without_a_click(self):
        error, clicks, _, _ = self.click(focused=False)
        self.assertIsInstance(error, RuntimeError)
        self.assertIn('click was not tested', str(error))
        self.assertNotIn('lost focus', str(error))
        self.assertEqual(clicks, [])

    def test_a_missing_serial_log_still_reports_the_loss(self):
        self.assertIn('serial.log could not be read', self.assert_lost(self.click(lost_from=1, serial=False)))

    def test_a_log_without_trace_lines_still_reports_the_loss(self):
        self.assertIn('no focus trace', self.assert_lost(self.click(lost_from=1, trace=[])))

    def test_the_browser_leg_clicks_between_the_clipboard_read_and_the_retype(self):
        import core_apps_web
        calls = []

        class Stop(Exception):
            pass

        def replace(desktop, actor, value, name):
            calls.append(('replace', value))
            if value == '':
                raise Stop
        desktop = mock.MagicMock(nonce='n')
        desktop.guest.return_value = {'requests': []}
        with mock.patch.multiple(
                core_apps_web, _navigate=mock.DEFAULT, content=mock.DEFAULT, press=mock.DEFAULT,
                replace_field=replace,
                clipboard_text=lambda *a: calls.append('clipboard'),
                click_focused_field=lambda d, a, name: calls.append(('click', name))):
            with self.assertRaises(Stop):
                core_apps_web._browser(desktop, {'marker': 'm'}, {'url': 'http://127.0.0.1/'})
        self.assertEqual(calls, [('replace', 'cobalt-n'), 'clipboard',
                                 ('click', 'Qualification payload'), ('replace', '')])


class NavigateExactAddress(unittest.TestCase):
    """Run 46173659269: Epiphany completed the typed endpoint URL inline to
    its .../submitted?payload= history entry, and Enter loaded that page."""

    URL = 'http://127.0.0.1:38555/nonce/'

    def rig(self, completion):
        entry = dict(node('', 'text', [0, 1]), editable=True, text='', focused=True)
        log = []

        class Desktop:
            def select(self, actor):
                log.append('select')

            def tree(self, actor):
                return {'nodes': [DIALOG, dict(entry)]}

            def keys(self, *chord):
                log.append(chord)
                if chord == ('delete',):
                    entry['text'] = NavigateExactAddress.URL

            def type_ascii(self, text):
                log.append(('type', text))
                entry['text'] = text + completion

            def await_state(self, label, read, predicate, timeout=10):
                for _ in range(3):
                    value = read()
                    if predicate(value):
                        log.append(label)
                        return value
                raise TimeoutError(label)
        return Desktop(), log

    def test_inline_completion_is_deleted_before_enter(self):
        from core_apps_web import _navigate
        desktop, log = self.rig('submitted?payload=x')
        _navigate(desktop, {'id': 'org.gnome.Epiphany'}, self.URL)
        self.assertEqual(log[-3:], [('delete',), 'web-address-typed', ('ret',)])

    def test_exact_address_goes_without_delete(self):
        from core_apps_web import _navigate
        desktop, log = self.rig('')
        _navigate(desktop, {'id': 'org.gnome.Epiphany'}, self.URL)
        self.assertNotIn(('delete',), log)
        self.assertEqual(log[-2:], ['web-address-typed', ('ret',)])

    def test_other_text_never_submits(self):
        from core_apps_web import _navigate
        desktop, log = self.rig('')
        desktop.type_ascii = lambda text: None
        with self.assertRaises(TimeoutError):
            _navigate(desktop, {'id': 'org.gnome.Epiphany'}, self.URL)
        self.assertNotIn(('ret',), log)


class LabelledRow(unittest.TestCase):
    """Run 46133891606: Characters 51's sidebar rows are nameless list items
    holding their category label."""

    def desktop(self, *extra):
        rows = [node('', 'list item', [0, 1, 0]), node('Recently Used', 'label', [0, 1, 0, 0, 0]),
                node('', 'list item', [0, 1, 1]), node('Emojis', 'label', [0, 1, 1, 0, 0])]

        class Desktop:
            def tree(self, actor):
                return {'nodes': [DIALOG] + rows + list(extra)}
        return Desktop()

    def test_row_holding_the_label_is_returned(self):
        from core_apps_web import labelled_row
        found = labelled_row(self.desktop(), {'id': 'org.gnome.Characters'}, 'Recently Used')
        self.assertEqual(found['path'], [0, 1, 0])

    def test_label_outside_any_row_fails(self):
        from core_apps_web import labelled_row
        with self.assertRaises(RuntimeError):
            labelled_row(self.desktop(node('Search Result', 'label', [0, 2])),
                         {'id': 'org.gnome.Characters'}, 'Search Result')

    def test_content_title_repeating_the_label_is_not_a_row(self):
        # Run 46166901130: after restart the selected category's header
        # title repeats "Recently Used" outside any row.
        from core_apps_web import labelled_row
        found = labelled_row(self.desktop(node('Recently Used', 'label', [0, 3])),
                             {'id': 'org.gnome.Characters'}, 'Recently Used')
        self.assertEqual(found['path'], [0, 1, 0])

    def test_two_rows_holding_the_label_fail(self):
        from core_apps_web import labelled_row
        with self.assertRaises(RuntimeError):
            labelled_row(self.desktop(node('', 'list item', [0, 1, 2]),
                                      node('Recently Used', 'label', [0, 1, 2, 0, 0])),
                         {'id': 'org.gnome.Characters'}, 'Recently Used')


class LocationSettingsPage(unittest.TestCase):
    """Run 46182010858: GNOME 51 Settings answers a "Location" search with
    Privacy & Security (plus Date & Time and System), never a Location
    result; the Location page sits behind that panel's Location row."""

    def rig(self):
        search = node('Search', 'toggle button', [0, 0])
        entry = dict(node('', 'entry', [0, 1]), text='', focused=False)
        results = [node('Date & Time', 'button', [0, 2, 0]), node('Privacy & Security', 'button', [0, 2, 1]),
                   node('System', 'button', [0, 2, 2])]
        network = [node('Connected', 'switch', [0, 3, 0])]
        privacy = [node('Screen Lock', 'button', [0, 3, 0]), node('Location', 'button', [0, 3, 1]),
                   node('Location', 'label', [0, 3, 1, 0])]
        page = [node('Location', 'label', [0, 3, 0]), node('Automatic Device Location', 'switch', [0, 3, 1])]
        state = {'searching': False, 'content': network}
        log = []

        class Desktop:
            def start(self, app_id, name):
                return {'id': app_id}

            def tree(self, actor):
                return {'nodes': [DIALOG, search, dict(entry)] + (results if state['searching'] else []) +
                        state['content']}

            def click_path(self, actor, path):
                log.append(tuple(path))
                if path == search['path']:
                    state['searching'] = entry['focused'] = True
                elif path == results[1]['path']:
                    state['content'] = privacy
                elif path == privacy[1]['path'] and state['content'] is privacy:
                    state['content'] = page

            def keys(self, *chord):
                pass

            def type_ascii(self, text):
                entry['text'] = text

            def await_state(self, label, read, predicate, timeout=10):
                value = read()
                if not predicate(value):
                    raise TimeoutError(label)
                log.append(label)
                return value
        return Desktop(), log

    def test_location_page_is_reached_through_privacy(self):
        from core_apps_web import _location_settings
        desktop, log = self.rig()
        _location_settings(desktop)
        self.assertEqual(log[-4:], [(0, 2, 1), 'privacy-location-row', (0, 3, 1), 'actual-location-policy-page'])

    def test_other_switches_are_not_the_location_page(self):
        # The Network page shown before the search holds a "Connected"
        # switch; any-switch readiness passed on it.
        from core_apps_web import _LOCATION_MASTER, _switches
        network = {'nodes': [DIALOG, node('Connected', 'switch', [0, 3, 0]),
                             node('Location', 'label', [0, 3, 1])]}
        self.assertEqual(_switches(network, _LOCATION_MASTER), [])

    def test_switch_row_and_its_slider_are_one_switch(self):
        # AdwSwitchRow is a named switch-role row holding its GtkSwitch.
        from core_apps_web import _LOCATION_MASTER, _switches
        page = {'nodes': [DIALOG, node('Automatic Device Location', 'switch', [0, 3, 1]),
                          node('', 'switch', [0, 3, 1, 2])]}
        self.assertEqual([n['path'] for n in _switches(page, _LOCATION_MASTER)], [[0, 3, 1, 2]])
    def test_rerendered_switch_is_found_at_its_new_path(self):
        # The wait re-resolves by name instead of watching the clicked
        # path: a re-render moving the switch must not wedge it on the
        # stale path.
        from core_apps_web import _switch
        before = {'nodes': [DIALOG, dict(node('Automatic Device Location', 'switch', [0, 3, 1]), checked=True)]}
        after = {'nodes': [DIALOG, dict(node('Automatic Device Location', 'switch', [0, 3, 5]), checked=False)]}
        calls = {'trees': 0}

        class Desktop:
            def tree(self, actor):
                calls['trees'] += 1
                return after if calls['trees'] > 1 else before

            def click_path(self, actor, path):
                self.clicked = path

            def await_state(self, label, read, predicate, timeout=10):
                if not predicate(read()):
                    raise TimeoutError(label)
                return read()

        desktop = Desktop()
        _switch(desktop, None, 'Automatic Device Location', False)
        self.assertEqual(desktop.clicked, [0, 3, 1])

    def test_rerendered_duplicate_holds_instead_of_watching_either_path(self):
        # Run 46384884068: one master switch at click time, two showing
        # True at timeout. Persistent duplicates stay ambiguous and hold
        # the wait instead of watching a possibly stale path.
        from core_apps_web import _switch
        before = {'nodes': [DIALOG, dict(node('Automatic Device Location', 'switch', [0, 3, 1]), checked=True)]}
        after = {'nodes': [DIALOG, dict(node('Automatic Device Location', 'switch', [0, 3, 1]), checked=True),
                           dict(node('Automatic Device Location', 'switch', [0, 3, 2]), checked=True)]}
        calls = {'trees': 0}

        class Desktop:
            def tree(self, actor):
                calls['trees'] += 1
                return after if calls['trees'] > 1 else before

            def click_path(self, actor, path):
                pass

            def await_state(self, label, read, predicate, timeout=10):
                if not predicate(read()):
                    raise TimeoutError(label)
                return read()

        with self.assertRaises(TimeoutError):
            _switch(Desktop(), None, 'Automatic Device Location', False)

    def test_consumed_click_is_retried_inside_the_settle_budget(self):
        # Run 47952004210: the press reached the switch while the window
        # switcher's popup grab was still held, so it dismissed the grab
        # and the switch never toggled; the old one-click wait watched
        # the unchanged state for the whole budget. A switch still
        # showing the old state past the re-click grace is clicked again
        # at its re-resolved path.
        from unittest import mock
        from core_apps_web import _switch
        clicks = []

        class Desktop:
            def tree(self, actor):
                checked = len(clicks) < 2
                return {'nodes': [DIALOG, dict(node('Automatic Device Location', 'switch', [0, 3, 1]),
                                               checked=checked)]}

            def click_path(self, actor, path):
                clicks.append(list(path))

            def await_state(self, label, read, predicate, timeout=10):
                for _ in range(20):
                    if predicate(read()):
                        return read()
                raise TimeoutError(label)

        clock = {'now': 0.0}

        def monotonic():
            clock['now'] += 1.0
            return clock['now']

        with mock.patch('time.monotonic', monotonic):
            _switch(Desktop(), None, 'Automatic Device Location', False)
        self.assertEqual(clicks, [[0, 3, 1], [0, 3, 1]])


class RowsHolding(unittest.TestCase):
    """Nameless list rows found by the labels they draw. The real geocoder
    answers "Eiffel Tower" with about a dozen same-titled places."""

    def place(self, index, title, details):
        return [node('', 'list item', [0, 2, index]), node(title, 'label', [0, 2, index, 0, 0]),
                node(details, 'label', [0, 2, index, 0, 1])]

    def test_only_the_paris_eiffel_tower_is_the_result(self):
        from core_apps_web import _eiffel_tower_rows
        tree = {'nodes': [DIALOG] + self.place(0, 'Eiffel Tower', 'Avenue Anatole France, 75007, Paris')
                + self.place(1, 'Eiffel Tower', 'United States')
                + self.place(2, 'Eiffel Tower Park', 'Paris')}
        self.assertEqual([n['path'] for n in _eiffel_tower_rows(tree)], [[0, 2, 0]])

    def test_label_outside_a_row_is_no_row(self):
        from core_apps_web import _rows_holding
        tree = {'nodes': [DIALOG, node('Tokyo', 'label', [0, 1]), node('Japan', 'label', [0, 2])]}
        self.assertEqual(_rows_holding(tree, 'Tokyo', 'Japan'), [])

    def test_nested_rows_resolve_to_the_innermost(self):
        from core_apps_web import _rows_holding
        tree = {'nodes': [DIALOG, node('', 'list item', [0, 1]), node('', 'row', [0, 1, 0]),
                          node('Tokyo', 'label', [0, 1, 0, 0]), node('Japan', 'label', [0, 1, 0, 1])]}
        self.assertEqual([n['path'] for n in _rows_holding(tree, 'Tokyo', 'Japan')], [[0, 1, 0]])


class ShareSummary(unittest.TestCase):
    """Maps titles a place filled from OSM tags by the session language's
    name, so the share summary may read "Tour Eiffel"; it is bound by its
    coordinates and the place view's own title, not an English string."""

    SUMMARY = 'Tour Eiffel\n5, Avenue Anatole France, 75007, Paris\n48.85826, 2.29450'

    def tree(self, view_title, summary=SUMMARY):
        return {'nodes': [node('Maps', 'frame', [0]), node(view_title, 'label', [0, 1, 0]),
                          node('Open Location', 'dialog', [0, 2]), node(summary, 'label', [0, 2, 0, 0]),
                          node('https://openstreetmap.org/way/5013364', 'label', [0, 2, 0, 1])]}

    def test_native_name_summary_of_the_shown_place(self):
        from core_apps_web import _share_summary
        self.assertEqual(_share_summary(self.tree('Tour Eiffel'))['path'], [0, 2, 0, 0])

    def test_summary_naming_another_place_fails(self):
        from core_apps_web import _share_summary
        with self.assertRaises(RuntimeError):
            _share_summary(self.tree('Eiffel Tower'))

    def test_summary_elsewhere_fails(self):
        from core_apps_web import _share_summary
        with self.assertRaises(RuntimeError):
            _share_summary(self.tree('Tour Eiffel', 'Tour Eiffel\nParis\n40.68931, -74.04454'))


class AlarmMinuteCommit(unittest.TestCase):
    """Clocks saves the Minutes spin button's adjustment value, which typed
    text reaches only when focus leaves the field."""

    def test_typed_minute_is_committed_before_saving(self):
        from core_apps_web import _alarm_time
        hours = dict(node('Hours', 'spin button', [0, 1]), editable=True, text='00', focused=True)
        minutes = dict(node('Minutes', 'spin button', [0, 2]), editable=True, text='00', focused=False)
        fields = [hours, minutes]
        log = []

        class Desktop:
            def tree(self, actor):
                return {'nodes': [DIALOG] + [dict(f) for f in fields]}

            def click_path(self, actor, path):
                for f in fields:
                    if f['focused'] and f['path'] != path:
                        f['text'] = '%02d' % int(f['text'])
                    f['focused'] = f['path'] == path

            def keys(self, *chord):
                log.append(chord)
                if chord == ('tab',):
                    minutes['text'] = '%02d' % int(minutes['text'])
                    minutes['focused'] = False

            def type_ascii(self, text):
                next(f for f in fields if f['focused'])['text'] = text

            def await_state(self, label, read, predicate, timeout=10):
                value = read()
                if not predicate(value):
                    raise TimeoutError(label)
                log.append(label)
                return value
        _alarm_time(Desktop(), {'id': 'org.gnome.clocks'}, 7, 5, '24h')
        self.assertEqual((hours['text'], minutes['text']), ('07', '05'))
        self.assertEqual(log[-2:], [('tab',), 'actual-native-alarm-minute-committed'])


class AlarmNameEntry(unittest.TestCase):
    """Clocks 51's alarm Name entry is placeholder-only: its accessible
    name is empty, so the New Alarm dialog's sole plain text entry is
    the Name field (run 48944140730: Hours/Minutes spin buttons plus
    one nameless text node)."""

    def test_nameless_plain_entry_is_the_alarm_name_field(self):
        from core_apps_web import field
        tree = {'nodes': [
            dict(node('Hours', 'spin button', [0, 1]), editable=True, text='08'),
            dict(node('Minutes', 'spin button', [0, 2]), editable=True, text='23'),
            dict(node('', 'text', [0, 3]), editable=True, text='')]}

        class Desktop:
            def tree(self, actor):
                return tree
        found = field(Desktop(), {'id': 'org.gnome.clocks'}, roles=('text', 'entry'))
        self.assertEqual(found['path'], [0, 3])
        with self.assertRaisesRegex(RuntimeError, 'expected unique actual editable Name, observed 0'):
            field(Desktop(), {'id': 'org.gnome.clocks'}, 'Name')


class WeatherPlaces(unittest.TestCase):
    """The places button's name is its subtree's named content, not a label.

    Run 48211350771: after the negative search left its unmatched
    query in the popover entry, the button read "Paris, France Clear
    Entry" and the exact-name lookup found 0, killing the leg before
    the positive search was issued.
    """

    def desktop(self, *controls):
        class Desktop:
            def tree(self, actor):
                return {'nodes': [DIALOG] + list(controls)}
        return Desktop()

    def places(self, *controls):
        from core_apps_web import _weather_places
        return _weather_places(self.desktop(*controls), {'id': 'org.gnome.Weather'})

    def test_welcome_label_matches(self):
        found = self.places(node('Search for a city or country', 'button', [0, 1]))
        self.assertEqual(found['path'], [0, 1])

    def test_shown_city_matches_and_resolves_to_the_toggle(self):
        found = self.places(node('Paris, France', 'button', [0, 1]),
                            node('Paris, France', 'toggle button', [0, 1, 0]))
        self.assertEqual(found['path'], [0, 1, 0])

    def test_the_unmatched_query_left_in_the_entry_still_matches(self):
        found = self.places(node('Paris, France Clear Entry', 'button', [0, 1]),
                            node('Paris, France Clear Entry', 'toggle button', [0, 1, 0]),
                            node('Paris, France', 'label', [0, 1, 0, 0]),
                            node('', 'entry', [0, 1, 1, 0]))
        self.assertEqual(found['path'], [0, 1, 0])

    def test_the_open_popover_name_still_matches(self):
        name = 'Paris, France Search for a city Paris France New York United States'
        found = self.places(node(name, 'button', [0, 1]), node(name, 'toggle button', [0, 1, 0]))
        self.assertEqual(found['path'], [0, 1, 0])

    def test_an_unshown_city_does_not_match(self):
        with self.assertRaisesRegex(RuntimeError, 'expected unique actual'):
            self.places(node('Berlin, Germany Clear Entry', 'toggle button', [0, 1]))


class WeatherSearchEntry(unittest.TestCase):
    """Reaching the places entry is state-checked, never a blind toggle click.

    Run 48244928597: Esc left the places popover open (its closing
    observation shows the entry mapped, focused, holding the rejected
    query), the flow clicked the places toggle to "reopen" it, and the
    click closed the popover instead — the positive search's first
    read found no editable at all and the leg died.
    """

    def desktop(self, start_open):
        class Desktop:
            def __init__(self):
                self.open = start_open
                self.clicks = []

            def tree(self, actor):
                name = 'Paris, France Clear Entry' if self.open else 'Paris, France'
                controls = [node(name, 'button', [0, 1]), node(name, 'toggle button', [0, 1, 0]),
                            node('Paris, France', 'label', [0, 1, 0, 0])]
                if self.open:
                    entry = node('', 'entry', [0, 1, 1, 0])
                    entry.update(editable=True, text='tuna-no-real-city-nonce')
                    controls.append(entry)
                return {'nodes': [DIALOG] + controls}

            def click_path(self, actor, path):
                self.clicks.append(list(path))
                self.open = not self.open

            def await_state(self, label, read, predicate, timeout=10):
                row = read()
                if not predicate(row):
                    raise TimeoutError(label)
                return row

        return Desktop()

    def test_an_open_popovers_entry_is_used_without_a_click(self):
        from core_apps_web import _weather_search_entry
        desktop = self.desktop(start_open=True)
        found = _weather_search_entry(desktop, {'id': 'org.gnome.Weather'})
        self.assertEqual(found['path'], [0, 1, 1, 0])
        self.assertEqual(desktop.clicks, [])

    def test_a_shut_popover_is_opened_with_one_click(self):
        from core_apps_web import _weather_search_entry
        desktop = self.desktop(start_open=False)
        found = _weather_search_entry(desktop, {'id': 'org.gnome.Weather'})
        self.assertEqual(found['path'], [0, 1, 1, 0])
        self.assertEqual(desktop.clicks, [[0, 1, 0]])


class AlarmDialogButton(unittest.TestCase):
    """Runs 48944140730 and 48953847090: Clocks 51's recreated New Alarm
    dialog exposes its headerbar buttons with empty accessible names at
    [174,55,85,34] and [618,55,64,34]; upstream alarm-setup-dialog.ui
    defines _Cancel then _Add in that order."""

    DIALOG = {'name': 'New Alarm', 'role': 'dialog', 'path': [0, 0, 1], 'showing': True,
              'sensitive': True, 'bounds': [0, 0, 870, 690]}

    def desktop(self, cancel_name, add_name):
        cancel = {'name': cancel_name, 'role': 'button', 'path': [0, 0, 1, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0],
                  'showing': True, 'sensitive': True, 'bounds': [174, 55, 85, 34]}
        add = {'name': add_name, 'role': 'button', 'path': [0, 0, 1, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 2, 0, 0],
               'showing': True, 'sensitive': True, 'bounds': [618, 55, 64, 34]}
        nodes = [self.DIALOG, cancel, add]
        clicks = []

        class Desktop:
            def tree(self, actor):
                return {'nodes': nodes}

            def click_path(self, actor, path):
                clicks.append(list(path))
        return Desktop(), clicks, cancel['path'], add['path']

    def test_nameless_buttons_resolve_by_size_and_order(self):
        from core_apps_web import alarm_dialog_button
        desktop, clicks, cancel_path, add_path = self.desktop('', '')
        alarm_dialog_button(desktop, {'id': 'org.gnome.Clocks'}, 'Cancel')
        self.assertEqual(clicks, [cancel_path])
        alarm_dialog_button(desktop, {'id': 'org.gnome.Clocks'}, 'Add')
        self.assertEqual(clicks, [cancel_path, add_path])

    def test_named_buttons_are_preferred(self):
        from core_apps_web import alarm_dialog_button
        desktop, clicks, cancel_path, add_path = self.desktop('Cancel', 'Add')
        alarm_dialog_button(desktop, {'id': 'org.gnome.Clocks'}, 'Cancel')
        alarm_dialog_button(desktop, {'id': 'org.gnome.Clocks'}, 'Add')
        self.assertEqual(clicks, [cancel_path, add_path])

    def test_wrong_sizes_still_fail(self):
        from core_apps_web import alarm_dialog_button
        desktop, clicks, _, _ = self.desktop('', '')
        desktop.tree({'id': 'org.gnome.Clocks'})['nodes'][1]['bounds'] = [174, 55, 90, 34]
        with self.assertRaises(RuntimeError):
            alarm_dialog_button(desktop, {'id': 'org.gnome.Clocks'}, 'Cancel')
        self.assertEqual(clicks, [])


class AlarmConfigFailure(unittest.TestCase):
    """Run 51315164782: the saved alarm's row showed its switch and Delete
    button but no named title or time. The step still fails; it now says
    whether the alarm was persisted and what its row holds."""

    ACTOR = {'id': 'org.gnome.clocks'}
    EXPIRED = 'actual readiness absolute deadline expired: clocks-real-alarm-config'
    SAVED = {'name': 'core-alarm-x', 'hour': 7, 'minute': 5}

    @staticmethod
    def row_node(name, role, path, showing=True, text=None, bounds=(1, 2, 3, 4)):
        return {'name': name, 'role': role, 'path': path, 'showing': showing, 'text': text,
                'bounds': list(bounds) if showing else None}

    def tree(self, row_role='list item'):
        """Clocks 51.0 alarm-row.ui: row > box > [labels box, controls box]."""
        n = self.row_node
        return {'nodes': [
            n('Clocks', 'frame', [0], bounds=(0, 0, 870, 690)),
            n('World', 'page tab', [0, 0]),
            n('', row_role, [0, 1, 0], bounds=(9, 8, 700, 90)),
            n('', 'panel', [0, 1, 0, 0]),
            n('', 'panel', [0, 1, 0, 0, 0]),
            n('', 'label', [0, 1, 0, 0, 0, 0], text='07:05'),
            n('', 'label', [0, 1, 0, 0, 0, 1], showing=False),
            n('', 'panel', [0, 1, 0, 0, 1]),
            n('Enable Alarm', 'switch', [0, 1, 0, 0, 1, 0]),
            n('Delete', 'button', [0, 1, 0, 0, 1, 1])]}

    def expire(self, alarms, observation, guest_error=None, remapped=False, press_error=None,
               remap_error=None, restarted=False, restart_error=None, drawn=False):
        from core_apps_web import alarm_config_content
        from vm_native_desktop import NativeDesktop
        expired = TimeoutError(self.EXPIRED)
        expired.last_observation = observation
        reads = []
        self.pressed = []
        pressed = self.pressed
        self.restarted = []
        restarts = self.restarted
        label_after_restart = [self.row_node('core-alarm-x', 'label', [0])] if restarted else []
        tabs = [self.row_node(tab, 'page tab', [0, index]) | {'sensitive': True}
                for index, tab in enumerate(('World', 'Alarms'))]

        reported = [self.row_node('core-alarm-x', 'label', [0])] if remapped else []

        class Desktop:
            # The remap wait runs the real readiness loop, so its budget and
            # predicate are the ones the VM applies.
            _deadline = _uncertain = None

            def await_state(self, label, read, predicate, timeout=10):
                if not label.endswith(('-remapped', '-restarted')):
                    raise expired
                if remap_error is not None:
                    raise remap_error
                # A clock that jumps past the deadline keeps a miss instant.
                clock = itertools.count(step=4)
                with mock.patch('vm_native_desktop.time.monotonic', lambda: next(clock)), \
                        mock.patch('vm_native_desktop.time.sleep'):
                    return NativeDesktop.await_state(self, label, read, predicate, timeout=timeout)

            def retain(self, label, value):
                pass

            def tree(self, actor):
                return {'nodes': tabs}

            def press(self, actor, name, role=None):
                if press_error is not None:
                    raise press_error
                pressed.append((name, role))

            def observe(self, label, actor):
                if label.endswith('-drawn'):
                    return {'frame_path': 'frame.png', 'frame_bounds': [0, 0, 870, 690]}
                if label.endswith('-restarted'):
                    return {'nodes': label_after_restart}
                return {'nodes': reported}

            def restart(self, actor, search_name):
                if restart_error is not None:
                    raise restart_error
                restarts.append(search_name)
                return actor | {'window_id': 2}

            def guest(self, domain, operation, **arguments):
                reads.append((domain, operation, arguments))
                if guest_error is not None:
                    raise guest_error
                return {'values': {'alarms': alarms}}
        failure = None
        with mock.patch('core_apps_web._ocr_frame', return_value='07:05\nCore-alarm-x' if drawn else '07:05'):
            try:
                self.passed = alarm_config_content(Desktop(), self.ACTOR, 'core-alarm-x', 7, 5)
            except TimeoutError as error:
                failure = error
        self.assertEqual(reads, [('web', 'state', {'app': 'org.gnome.clocks'})])
        return expired, failure

    def unnamed_row(self):
        """Run 51857517359: the row holds its controls and no label at all."""
        return {'nodes': [node for node in self.tree()['nodes'] if node['role'] != 'label']}

    def test_a_drawn_name_reported_after_restart_passes_and_says_so(self):
        _, failure = self.expire([self.SAVED], self.unnamed_row(), restarted=True, drawn=True)
        self.assertIsNone(failure)
        actor, record = self.passed
        self.assertEqual(actor, self.ACTOR | {'window_id': 2})
        self.assertEqual((record['accessible_name'], record['drawn_after_add']), ('only-after-restart', True))

    def test_the_restart_reading_never_excuses_a_product_failure(self):
        filtered = self.tree()
        next(n for n in filtered['nodes'] if n['role'] == 'label').update(name='core-alarm-x', showing=False)
        cases = {'not drawn': dict(drawn=False), 'not persisted': dict(alarms=[]),
                 'no name after restart': dict(restarted=False), 'label filtered out': dict(observation=filtered),
                 'no row': dict(observation={'nodes': self.tree()['nodes'][:2]})}
        for case, change in cases.items():
            with self.subTest(case):
                arguments = dict(alarms=[self.SAVED], observation=self.unnamed_row(), restarted=True, drawn=True) | change
                _, failure = self.expire(**arguments)
                self.assertIsInstance(failure, TimeoutError)

    def test_persisted_alarm_still_fails_and_describes_its_row(self):
        tree = self.tree()
        _, failure = self.expire([self.SAVED], tree)
        self.assertEqual(str(failure), self.EXPIRED + '; alarm persisted: yes; name drawn: no; '
                         'after remapping the Alarms page: name still not reported; '
                         'after restarting Clocks: name still not reported; alarm row: '
                         'row [9,8,700,90], frame [0,0,870,690]; '
                         'label "" text shown [1,2,3,4], label "" no-text hidden no-bounds, '
                         'list item "" no-text shown [9,8,700,90], '
                         + 'panel "" no-text shown [1,2,3,4], ' * 3 +
                         'switch "Enable Alarm" no-text shown [1,2,3,4], '
                         'button "Delete" no-text shown [1,2,3,4]')
        self.assertIs(failure.last_observation, tree)

    def test_without_a_list_item_the_controls_parent_is_the_row(self):
        _, failure = self.expire([self.SAVED], self.tree(row_role='panel'))
        self.assertIn("alarm row: no list item found, using the parent of the controls' box; "
                      'row [1,2,3,4], frame [0,0,870,690]; label "" text shown', str(failure))

    def test_a_filtered_label_with_the_expected_name_is_named_and_still_fails(self):
        for key in ('name', 'text'):
            for state, bounds, why in ((True, (1, 700, 3, 4), 'outside the window [1,700,3,4]'),
                                       (False, None, 'not showing no-bounds')):
                with self.subTest(key=key, why=why):
                    tree = self.tree()
                    label = next(node for node in tree['nodes'] if node['role'] == 'label')
                    label.update({key: 'core-alarm-x', 'showing': state, 'bounds': bounds and list(bounds)})
                    _, failure = self.expire([self.SAVED], tree)
                    self.assertIn('; alarm row: the label with the expected name is in the row but filtered out: '
                                  + why + '; row ', str(failure))
        _, failure = self.expire([self.SAVED], self.tree())
        self.assertNotIn('filtered out', str(failure))

    def test_a_different_alarm_is_not_the_persisted_one(self):
        for change in ({'name': 'other'}, {'hour': 8}, {'minute': 6}):
            with self.subTest(change):
                _, failure = self.expire([self.SAVED | change], self.tree())
                self.assertIn('; alarm persisted: no; name drawn: not checked; ', str(failure))

    def test_a_missing_row_or_tree_is_named(self):
        for observation in (None, {'nodes': self.tree()['nodes'][:9]}):
            _, failure = self.expire([], observation)
            self.assertEqual(str(failure), self.EXPIRED + '; alarm persisted: no; name drawn: not checked; '
                             'after remapping the Alarms page: name still not reported; '
                             'after restarting Clocks: name still not reported; alarm row: not found')

    def test_a_timeout_reports_whether_remapping_the_page_exposes_the_name(self):
        """Run 51628235206, 01946-clocks-real-alarm-config.png draws the
        name and time; 01947-failed-clocks-real-alarm-config.json holds two
        childless groupings where their labels belong."""
        n = self.row_node
        tree = {'nodes': [
            n('', 'frame', [0], bounds=(0, 0, 870, 690)),
            n('', 'list item', [0, 0], bounds=(148, 64, 573, 91)),
            n('', 'panel', [0, 0, 0], bounds=(160, 76, 453, 63)),
            n('', 'grouping', [0, 0, 0, 0], bounds=(160, 76, 453, 18)),
            n('', 'grouping', [0, 0, 0, 1], bounds=(160, 139, 453, 0)),
            n('Enable Alarm', 'switch', [0, 0, 1, 0], bounds=(613, 94, 46, 26)),
            n('Delete', 'button', [0, 0, 1, 1], bounds=(671, 90, 34, 34))]}
        for remapped, result in ((True, 'name reported'), (False, 'name still not reported')):
            with self.subTest(result):
                _, failure = self.expire([self.SAVED], tree, remapped=remapped)
                self.assertIn('; after remapping the Alarms page: ' + result + ';', str(failure))
                restart = [] if remapped else [('Alarms', 'page tab')]
                self.assertEqual(self.pressed, [('World', 'page tab'), ('Alarms', 'page tab')] + restart)
                # The diagnostic never turns the failure into a pass, nor
                # replaces what the step last saw.
                self.assertIs(failure.last_observation, tree)

    def test_a_name_still_missing_after_remapping_is_checked_after_a_restart(self):
        """A restarted Clocks builds the alarm row at startup, which tells a
        row added at run time from a row that never exposes its labels."""
        for restarted, result in ((True, 'name reported'), (False, 'name still not reported')):
            with self.subTest(result):
                _, failure = self.expire([self.SAVED], self.tree(), restarted=restarted)
                self.assertIn('; after restarting Clocks: ' + result + '; alarm row: ', str(failure))
                self.assertEqual(self.restarted, ['Clocks'])
        _, failure = self.expire([self.SAVED], self.tree(), remapped=True)
        self.assertNotIn('after restarting', str(failure))
        self.assertEqual(self.restarted, [])
        _, failure = self.expire([self.SAVED], self.tree(), restart_error=RuntimeError('stayed'))
        self.assertIn('; after restarting Clocks: not tried (RuntimeError); alarm row: row ', str(failure))

    def test_a_remap_that_cannot_be_tried_keeps_the_rest_of_the_report(self):
        _, failure = self.expire([self.SAVED], self.tree(), press_error=RuntimeError('rejected'))
        self.assertIn('; after remapping the Alarms page: not tried (RuntimeError); alarm row: row ', str(failure))

    def test_a_cut_off_remap_wait_does_not_claim_the_name_is_missing(self):
        """Only a wait that observed the page and ran out says anything about
        the name."""
        from vm_native_desktop import LegBudgetExhausted
        spent = LegBudgetExhausted('leg budget exhausted')
        spent.last_observation = {'nodes': []}
        unread = TimeoutError('every read failed')
        unread.last_observation = None
        for error in (spent, unread, TimeoutError('guest child not retired')):
            with self.subTest(str(error)):
                _, failure = self.expire([self.SAVED], self.tree(), remap_error=error)
                self.assertIn('; after remapping the Alarms page: not tried (%s); alarm row: row '
                              % type(error).__name__, str(failure))

    def test_a_failed_guest_read_keeps_the_original_error(self):
        expired, failure = self.expire([], self.tree(), RuntimeError('guest read failed'))
        self.assertIs(failure, expired)
        self.assertEqual(str(failure), self.EXPIRED)

    def test_the_visible_name_is_what_passes(self):
        from core_apps_web import alarm_config_content
        shown = self.tree()
        shown['nodes'].append(self.row_node('core-alarm-x', 'label', [0, 1, 0, 0, 0, 2]))

        class Desktop:
            def await_state(self, label, read, predicate, timeout=10):
                assert predicate(shown) and not predicate({'nodes': shown['nodes'][:-1]})
                return shown
        self.assertEqual(alarm_config_content(Desktop(), self.ACTOR, 'core-alarm-x', 7, 5),
                         (self.ACTOR, {'accessible_name': 'after-add'}))


class ForecastRetry(unittest.TestCase):
    """Run 51859607353: one request to the live weather services failed, and
    the failure named neither the service nor the error."""

    DOWN = {'ok': False, 'status': 503, 'error': 'HTTP Error 503'}
    UP = {'ok': True, 'status': 200, 'error': None}
    UNAVAILABLE = {'available': False, 'reason': 'invalid-or-network-error', 'station': 'KNYC',
                   'latitude': 40.7, 'longitude': -74.0,
                   'provider_messages': ['Failed to get METAR data: timed out']}

    NO_ANSWER = {'ok': False, 'status': None, 'error': 'timed out'}
    GOOD = {'available': True, 'celsius': 3}

    def desktop(self, answers, probes=()):
        """`answers` and `probes` are consumed one per guest call; an
        exception among them is raised. A probe is METAR's result."""
        up = self.UP

        class Desktop:
            calls, restarted = [], []

            def guest(self, domain, operation, **arguments):
                self.calls.append(operation)
                if operation == 'forecast':
                    value = answers.pop(0)
                else:
                    value = probes.pop(0) if probes else up
                if isinstance(value, Exception):
                    raise value
                return dict(value) if operation == 'forecast' else {'metar': value, 'met.no': up}

            def restart(self, actor, search_name):
                self.restarted.append(search_name)
                return actor | {'window_id': 2}
        return Desktop()

    def read(self, answers, probes=()):
        from core_apps_web import _forecast_reading
        desktop = self.desktop(list(answers), list(probes))
        with mock.patch('core_apps_web.time.sleep'):
            return _forecast_reading(desktop), desktop.calls

    def failure(self, answers, probes=()):
        with self.assertRaises(RuntimeError) as caught:
            self.read(answers, probes)
        return str(caught.exception)

    def test_a_retry_that_succeeds_keeps_the_failed_attempt(self):
        value, calls = self.read([self.UNAVAILABLE, self.GOOD], [self.DOWN])
        self.assertEqual(calls, ['forecast', 'forecast-services', 'forecast'])
        self.assertEqual(value['earlier_attempts'][0]['services']['metar'], self.DOWN)

    def test_a_service_that_does_not_answer_is_an_outage(self):
        self.assertRegex(self.failure([self.UNAVAILABLE] * 3, [self.DOWN] * 3),
                         '^external-weather-outage: .*metar: HTTP Error 503.*Failed to get METAR data: timed out')

    def test_services_that_answer_make_it_a_product_failure(self):
        self.assertRegex(self.failure([self.UNAVAILABLE] * 3), '^weather-product-failure: both services answered')

    def test_one_failed_probe_does_not_excuse_a_later_product_failure(self):
        message = self.failure([self.UNAVAILABLE] * 3, [self.DOWN])
        self.assertRegex(message, '^weather-product-failure: .*attempt 1: metar: HTTP Error 503')

    def test_no_http_answer_is_not_called_an_external_outage(self):
        message = self.failure([self.UNAVAILABLE] * 3, [self.NO_ANSWER] * 3)
        self.assertRegex(message, '^weather-services-not-reachable-from-guest: .*metar: timed out')

    def test_a_probe_that_raises_neither_ends_the_retry_nor_hides_the_diagnosis(self):
        stalled = TimeoutError('probe stalled')
        value, calls = self.read([self.UNAVAILABLE, self.GOOD], [stalled])
        self.assertIn('probe stalled', value['earlier_attempts'][0]['services']['probe_error'])
        message = self.failure([self.UNAVAILABLE] * 3, [stalled] * 3)
        self.assertRegex(message, '^weather-cause-unknown: .*probe stalled.*Failed to get METAR data')

    def test_every_attempts_reason_is_in_the_failure(self):
        message = self.failure([RuntimeError('city not persisted'), self.UNAVAILABLE, self.UNAVAILABLE])
        self.assertRegex(message, 'city not persisted.*invalid-or-network-error')

    def test_a_read_that_raises_is_retried_and_probed(self):
        value, calls = self.read([TimeoutError('read stalled'), self.GOOD])
        self.assertEqual(calls, ['forecast', 'forecast-services', 'forecast'])
        self.assertIn('read stalled', value['earlier_attempts'][0]['reason'])

    def test_an_unretired_guest_child_or_a_spent_leg_stops_at_once(self):
        from core_apps_web import _forecast_reading
        from vm_native_desktop import LegBudgetExhausted
        for answers, probes, uncertain in (([TimeoutError('child')], [], True),
                                           ([self.UNAVAILABLE], [TimeoutError('child')], True),
                                           ([LegBudgetExhausted('spent')], [], False),
                                           ([self.UNAVAILABLE], [LegBudgetExhausted('spent')], False)):
            desktop = self.desktop(list(answers), list(probes))
            if uncertain:
                desktop._uncertain = {'guest_exec_state': 'known'}
            with self.assertRaises(TimeoutError):
                _forecast_reading(desktop)
            self.assertEqual(len(desktop.calls), 2 if probes else 1)

    def test_weather_is_restarted_only_after_a_retry(self):
        from core_apps_web import _forecast_after_retry
        actor = {'id': 'org.gnome.Weather', 'window_id': 1}
        for answers, window, restarted in (([self.GOOD], 1, []), ([self.UNAVAILABLE, self.GOOD], 2, ['Weather'])):
            desktop = self.desktop(list(answers))
            with mock.patch('core_apps_web.time.sleep'):
                current, value = _forecast_after_retry(desktop, actor)
            self.assertEqual((current['window_id'], desktop.restarted, value['celsius']), (window, restarted, 3))


class WeatherWait(unittest.TestCase):
    """The Weather app's own waits for live data name the cause too."""

    SHOWN = {'nodes': [DIALOG, node('New York', 'label', [0, 1])]}

    # gnome-weather 50.0 while GWeather has not emitted `updated`: the header's
    # Hourly/Daily switcher and a spinner, with no city name anywhere.
    LOADING = {'nodes': [DIALOG, node('Hourly', 'toggle button', [0, 1]), node('Daily', 'toggle button', [0, 2]),
                         node('', 'animation', [0, 3])]}

    def wait(self, observation, metar, uncertain=None, error=None, place='New York'):
        from core_apps_web import _weather_wait
        up = ForecastRetry.UP
        asked = []

        class Desktop:
            _uncertain = uncertain

            def await_state(self, label, read, predicate, timeout=10):
                expired = error or TimeoutError('deadline expired: ' + label)
                expired.last_observation = observation
                raise expired

            def guest(self, domain, operation, **arguments):
                asked.append(arguments['station'])
                return {'metar': metar, 'met.no': up}
        with self.assertRaises(TimeoutError) as caught:
            _weather_wait(Desktop(), 'weather-dated-actual-forecast', {'id': 'org.gnome.Weather'},
                          place, lambda row: False)
        self.assertIs(caught.exception.last_observation, observation)
        return str(caught.exception), asked

    def test_an_expired_wait_is_attributed_and_still_fails(self):
        for metar, prefix in ((ForecastRetry.DOWN, 'external-weather-outage: '),
                              (ForecastRetry.UP, 'weather-product-failure: ')):
            message, asked = self.wait(self.SHOWN, metar)
            self.assertIn('deadline expired: weather-dated-actual-forecast; ' + prefix, message)
            self.assertEqual(asked, ['KNYC'])

    def test_a_city_view_still_loading_is_attributed(self):
        for place, station in (('Paris', 'LFPB'), ('New York', 'KNYC')):
            message, asked = self.wait(self.LOADING, ForecastRetry.DOWN, place=place)
            self.assertIn("Weather's city view was still loading; external-weather-outage: ", message)
            self.assertEqual(asked, [station])

    def test_a_loaded_page_without_the_place_is_not_blamed_on_the_weather(self):
        loaded = {'nodes': self.LOADING['nodes'] + [node('Berlin', 'label', [0, 4]), node('7°', 'label', [0, 5])]}
        message, asked = self.wait(loaded, ForecastRetry.DOWN)
        self.assertEqual(asked, [])

    def test_a_missing_place_or_a_stopped_leg_is_not_blamed_on_the_weather(self):
        from vm_native_desktop import LegBudgetExhausted
        for change in (dict(observation=None), dict(observation={'nodes': [DIALOG]}),
                       dict(uncertain={}), dict(error=LegBudgetExhausted('spent'))):
            arguments = dict(observation=self.SHOWN, metar=ForecastRetry.DOWN) | change
            message, asked = self.wait(**arguments)
            self.assertEqual(asked, [])
            self.assertNotRegex(message, 'external-|weather-(product|cause|services)')

    def test_every_live_data_wait_in_the_journey_is_attributed(self):
        source = (ROOT / 'scripts/lib/core_apps_web.py').read_text()
        journey = source[source.index('def _weather(desktop'):source.index('def _elapsed(')]
        self.assertEqual(journey.count('_weather_wait('), 4)
        self.assertNotRegex(journey, r'(await_state\(|content\(desktop, actor, )"weather-(actual-location|dated|content|real-provider)')


class ForecastServices(unittest.TestCase):
    def web(self):
        sys.path.insert(0, str(ROOT / 'packaging/marlin/vm-lane/core-apps'))
        import web
        return web

    class Response(io.BytesIO):
        status = 200

    def test_each_service_is_named_with_its_status_and_error(self):
        import urllib.error
        web = self.web()

        def urlopen(request, timeout):
            if 'aviationweather' in request.full_url:
                return self.Response(b'<response><data num_results="0" /></response>')
            raise urllib.error.HTTPError(request.full_url, 503, 'Service Unavailable', {}, None)
        with mock.patch('web.urllib.request.urlopen', urlopen):
            result = web._forecast_services('KNYC', 40.7789, -73.9692)
        self.assertEqual(result['metar'], {'ok': False, 'status': 200, 'error': 'no observation in the answer'})
        self.assertEqual((result['met.no']['ok'], result['met.no']['status']), (False, 503))
        self.assertIn('503', result['met.no']['error'])

    def test_a_stalled_service_is_reported_within_the_total_deadline(self):
        web = self.web()
        release = threading.Event()
        self.addCleanup(release.set)

        def urlopen(request, timeout):
            if 'aviationweather' in request.full_url:
                release.wait(5)
            return self.Response(b'<raw_text>METAR</raw_text><weatherdata>')
        started = time.monotonic()
        with mock.patch('web.urllib.request.urlopen', urlopen), \
                mock.patch('web.FORECAST_SERVICES_SECONDS', 0.2):
            result = web._forecast_services('KNYC', 40.7789, -73.9692)
        self.assertLess(time.monotonic() - started, 4)
        self.assertEqual(result['metar'], {'ok': False, 'status': None, 'error': 'timed out'})
        self.assertTrue(result['met.no']['ok'])


class MapTilesFailureRecord(unittest.TestCase):
    """Run 51554044680, 00814-failed-guest-web-map-tiles.json: the cached tile
    differed from the fetched one (web.py:627), and the record kept only the
    source line, not the tile, the cache entry or the HTTP response."""

    KEY = 'https___tileserver_gnome_org_data_v3__z___x___y__pbf'

    @staticmethod
    def tile(layer):
        def block(field, payload):
            return bytes([field << 3 | 2, len(payload)]) + payload
        feature = bytes([3 << 3, 3]) + block(4, b'\x09\x02\x02')
        return block(3, block(1, layer) + block(2, feature) + bytes([15 << 3, 2]))

    def failure(self, served, headers=None, rows=1):
        sys.path.insert(0, str(ROOT / 'packaging/marlin/vm-lane/core-apps'))
        import guest
        import web
        with tempfile.TemporaryDirectory() as scratch:
            home = Path(scratch)
            start = home / 'content-start.json'
            start.write_text('{"unix_ns": 0}')
            cache = home / '.cache/shumate'
            tiles = []
            for index in range(rows):
                tile = cache / self.KEY / '14' / str(8298 + index) / '5635.png'
                tile.parent.mkdir(parents=True)
                tile.write_bytes(self.tile(b'water'))
                tiles.append(tile)
            with sqlite3.connect(cache / 'cache.db') as connection:
                connection.execute('CREATE TABLE tiles (filename TEXT PRIMARY KEY, etag TEXT, '
                                   'popularity INT DEFAULT 1, size INT DEFAULT 0)')
                connection.executemany('INSERT INTO tiles (filename, etag) VALUES (?, ?)',
                                       [(str(tile), 'W/"cached"') for tile in tiles])

            class Context:
                def path(self, name):
                    return start
            context = Context()
            context.home = home

            class Response(io.BytesIO):
                status = 200
                url = 'https://tileserver.gnome.org/data/v3/14/8298/5635.pbf'
            response = Response(served)
            response.headers = headers or {}
            with mock.patch('urllib.request.urlopen', return_value=response):
                # Not assertRaises: it drops the traceback the receipt's sites come from.
                try:
                    web._map_tiles(context)
                except RuntimeError as error:
                    return guest.error_receipt(error, ['web', 'map-tiles'])
            self.fail('map-tiles admitted a tile that differs from the served one')

    def test_mismatch_names_the_tile_cache_entry_and_response(self):
        cached, served = self.tile(b'water'), self.tile(b'building')
        receipt = self.failure(gzip.compress(served), {
            'Content-Encoding': 'gzip', 'ETag': 'W/"served"', 'Age': '172629'})
        record = receipt['map_tiles']
        self.assertEqual(record['failed'], 'native Maps cache differs from actual GNOME tile provider payload')
        self.assertEqual(record['listed'], 1)
        [row] = record['rows']
        self.assertEqual(row['file'], self.KEY + '/14/8298/5635.png')
        self.assertEqual(row['etag'], 'W/"cached"')
        self.assertGreater(row['mtime_ns'], 0)
        self.assertEqual(record['cached'], {'bytes': len(cached), 'sha256': hashlib.sha256(cached).hexdigest()})
        self.assertEqual(record['network'], {
            'status': 200, 'encoding': 'gzip', 'etag': 'W/"served"', 'age': '172629',
            'bytes': len(served), 'sha256': hashlib.sha256(served).hexdigest()})

    def test_the_host_admits_the_largest_record(self):
        import json

        from vm_guest_agent import valid_core_apps_error
        long = '"' * 4000
        receipt = self.failure(b'other', {'ETag': long, 'Age': long}, rows=16)
        self.assertEqual(len(receipt['map_tiles']['rows']), 1)
        self.assertTrue(valid_core_apps_error(receipt))
        self.assertLessEqual(len(json.dumps({'core_apps_error': receipt})), 4096)
        receipt['map_tiles']['unknown'] = 1
        self.assertFalse(valid_core_apps_error(receipt))


class HelpSearchResults(unittest.TestCase):
    """Run 51888758936: "Set keyboard shortcuts" is the 17th result for
    "keyboard". WebKit reports the links below the window as not showing."""

    NAMES = ('Find the accessibility menu', 'Read screen aloud', 'Turn on slow keys', 'Turn on sticky keys',
             'Accessibility', 'Turn Bluetooth on or off', 'Copy or move files and folders',
             'Delete files and folders', 'Make the keyboard cursor blink', 'What is the Menu key?',
             'What is the Super key?', 'Use alternative keyboard layouts', 'Keyboard navigation',
             'Use an on-screen keyboard', 'Manage repeated key presses', 'Set keyboard shortcuts')

    def test_a_result_below_the_window_is_scrolled_into_view(self):
        import core_apps
        from core_apps_web import _help_reveal, nodes
        names = self.NAMES

        class Desktop(core_apps.Desktop):
            # The real await_state and wheel; only the VM behind them is faked.
            def __init__(self):
                self._deadline = self._uncertain = None
                self.qmp = mock.Mock()
                self.rested = []

            def observe(self, label, actor):
                rows = [{'name': 'Help', 'role': 'frame', 'path': [0], 'showing': True,
                         'bounds': [0, 0, 960, 630]}]
                turns = [c for c in self.qmp.cmd.call_args_list
                         if c.kwargs['events'][0]['data'] == {'down': True, 'button': 'wheel-down'}]
                for index, name in enumerate(names):
                    y = 87 + 60 * index - 50 * len(turns)
                    seen = 0 <= y < 630
                    rows.append({'name': name, 'role': 'link', 'path': [0, index], 'showing': seen,
                                 'bounds': [0, y, 960, 60] if seen else None})
                return {'nodes': rows}

            def rest_pointer(self, actor, tree, node):
                self.rested.append(node)

            def retain(self, label, value):
                pass

        desktop = Desktop()
        with mock.patch.object(core_apps.time, 'sleep'):
            row = _help_reveal(desktop, {}, 'help-real-installed-search', 'Set keyboard shortcuts')
        self.assertIn('Set keyboard shortcuts', [n['name'] for n in nodes(row)])
        self.assertTrue(desktop.rested)
        self.assertTrue(all(n['role'] == 'link' and n['showing'] for n in desktop.rested))


class HelpAddBookmark(unittest.TestCase):
    """Run 51909605761: opening Yelp's bookmark popover renames its menu button
    and that button's toggle "Add Bookmark" after the popover's own button (GTK
    names a label-less button from its content), so the name matches three."""

    MENU = [0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 2, 0, 0]

    def rig(self, popover_buttons=1):
        frame = {'name': '', 'role': 'frame', 'path': [0], 'showing': True, 'sensitive': True,
                 'bounds': [0, 0, 960, 630]}

        def at(name, role, tail, bounds):
            return dict(node(name, role, self.MENU + tail), bounds=bounds)

        def header(name):
            return [at(name, 'button', [], [719, 0, 34, 34]), at(name, 'toggle button', [0], [719, 0, 34, 34])]

        popover = [at('', 'panel', [1], [598, 38, 326, 316])]
        for index in range(popover_buttons):
            popover += [at('Add Bookmark', 'button', [1, 0, 0, 1 + index], [627, 289, 268, 34]),
                        at('Add Bookmark', 'label', [1, 0, 0, 1 + index, 0], [627, 289, 234, 24])]
        log = []

        class Desktop:
            reads = 0

            def tree(self, actor):
                if 'press' not in [entry[0] for entry in log]:
                    return {'nodes': [frame] + header('Bookmarks')}
                self.reads += 1
                # The first read after the press is before the popover is mapped.
                return {'nodes': [frame] + (header('Bookmarks') if self.reads == 1
                                            else header('Add Bookmark') + popover)}

            def press(self, actor, name, role=None):
                log.append(('press', name, role))

            def click_path(self, actor, path):
                log.append(('click', list(path)))

            def await_state(self, label, read, predicate, timeout=10):
                for _ in range(3):
                    value = read()
                    if predicate(value):
                        return value
                raise TimeoutError(label)
        return Desktop(), log

    def test_presses_the_button_drawn_in_the_open_popover(self):
        from core_apps_web import _help_add_bookmark
        desktop, log = self.rig()
        _help_add_bookmark(desktop, {'id': 'org.gnome.Yelp'})
        self.assertEqual(log, [('press', 'Bookmarks', 'toggle button'),
                               ('click', self.MENU + [1, 0, 0, 1])])

    def test_the_recorded_name_alone_matches_three_controls(self):
        from core_apps_web import press
        desktop, _log = self.rig()
        desktop.press(None, 'Bookmarks', role='toggle button')
        desktop.tree(None)
        with self.assertRaisesRegex(RuntimeError, 'Add Bookmark, observed 3'):
            press(desktop, {}, 'Add Bookmark')

    def test_two_popover_buttons_or_none_fail(self):
        from core_apps_web import _help_add_bookmark
        for count, error in ((2, RuntimeError), (0, TimeoutError)):
            desktop, log = self.rig(popover_buttons=count)
            with self.assertRaises(error):
                _help_add_bookmark(desktop, {'id': 'org.gnome.Yelp'})
            self.assertNotIn('click', [entry[0] for entry in log])


class HelpInstalledContent(unittest.TestCase):
    """Yelp draws neither Mallard comments nor page info, so their
    paragraphs can never be on screen."""

    def test_editorial_comment_paragraphs_are_not_expected_on_screen(self):
        import web
        page = (b'<page xmlns="http://projectmallard.org/1.0/" id="keyboard-shortcuts-set">'
                b'<info><license><p>Licence text.</p></license></info><title>Set keyboard shortcuts</title>'
                b'<comment><p>Define shortcuts, using Shortcuts tab.</p></comment>'
                b'<p>To change the key or keys to be pressed for a keyboard shortcut:</p>'
                b'<steps><item><p>Click on <gui>Settings</gui>.</p></item></steps></page>')
        with mock.patch.object(web.Path, 'is_file', return_value=True), \
                mock.patch.object(web.Path, 'read_bytes', return_value=page):
            found = web._help_content(mock.Mock())
        self.assertEqual(found['pages'][2]['paragraphs'],
                         ['To change the key or keys to be pressed for a keyboard shortcut:',
                          'Click on Settings.'])


if __name__ == '__main__':
    unittest.main()
