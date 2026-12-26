"""press() control matching in the data leg: a GtkMenuButton and the toggle
button inside it share one name and resolve to the inner toggle, the one with
an accessible action; genuinely distinct duplicates still fail.
Helper-validator controls only.
"""
import importlib.util
import sys
import types
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'scripts' / 'lib'))
import core_apps_data
import core_apps_legs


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

    def rig(self, dialog=True, lag=0, before=0):
        # `before` adds stops ahead of the row, like Preferences' style cells.
        stops = [[0, 0, 1, 9, index] for index in range(before)] + self.STOPS
        desktop = Desktop([])
        state = {'at': 0, 'shown': 0, 'pending': 0, 'keys': []}
        names = ['Cell'] * before + ['Close', 'Font', 'Display Line Numbers']

        def tree(actor):
            # A lagging read still shows focus where it was before the Tab.
            if state['pending']:
                state['pending'] -= 1
            else:
                state['shown'] = state['at']
            nodes = [dict(node('Text Editor', 'frame', [0]), focused=False)]
            if dialog:
                nodes.append(dict(node('Preferences', 'dialog', [0, 0, 1]), focused=False))
                for index, (path, name) in enumerate(zip(stops, names)):
                    nodes.append(dict(node(name, 'switch' if name == 'Display Line Numbers' else 'button', path),
                                      focused=index == state['shown']))
            else:
                nodes.append(dict(node('Document', 'text', [0, 1]), focused=True))
            return {'nodes': nodes}

        def keys(*chord):
            state['keys'].append(chord)
            state['at'] = (state['at'] + 1) % len(stops)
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

    def test_each_stop_has_its_own_wait(self):
        """Run 51756905775: ten stops at about 2.5 s each spent the single
        30 s wait one Tab short of Display Line Numbers. One wait here allows
        12 reads, fewer than the whole walk needs."""
        desktop, state = self.rig(before=20)
        self.focus(desktop)
        self.assertEqual(state['keys'], [('tab',)] * 22)

    def test_a_walk_that_never_reaches_the_row_ends(self):
        desktop, state = self.rig(before=200)
        with self.assertRaisesRegex(RuntimeError, 'line-numbers: focus not reached'):
            self.focus(desktop)
        self.assertLessEqual(len(state['keys']), 40)

    def test_no_tab_reaches_the_window_without_the_dialog(self):
        desktop, state = self.rig(dialog=False)
        with self.assertRaises(TimeoutError):
            self.focus(desktop)
        self.assertEqual(state['keys'], [])


class CalendarDeleteAbort(unittest.TestCase):
    """Run 46309595052: Calendar 51 aborted 5 s after Delete, on its focus g_assert."""

    MESSAGE = ('GcalMonthViewRow:ERROR:../gnome-calendar/src/gui/views/gcal-month-view-row.c:1459:'
               + core_apps_data.CALENDAR_DELETE_ABORT)

    def run_after_delete(self, record):
        calls = []
        class Fake:
            def await_state(self, label, read, predicate, timeout=10):
                value = read()
                if not predicate(value):
                    raise TimeoutError(label)
                return value
            def guest(self, domain, operation, **arguments):
                calls.append(operation)
                if operation == 'departed':
                    return {'original_process_departed': True}
                return {'ready': True, 'record': record}
            def start(self, app_id, search_name):
                calls.append(('start', app_id))
                return {'id': app_id, 'pid': 2}
        actor, evidence = core_apps_data._calendar_after_delete(Fake(), {'pid': 1}, 'calendar-local')
        return actor, evidence, calls

    def record(self, **changes):
        value = {'exe': '/usr/bin/gnome-calendar', 'signal': 6, 'app_messages': ['**', self.MESSAGE],
                 'coredump_message': '#5 0x55 gcal_month_view_row_focus_underlying_cell (gnome-calendar + 0x5a2d2)'}
        value.update(changes)
        return value

    def test_the_focus_abort_starts_a_fresh_calendar(self):
        actor, evidence, calls = self.run_after_delete(self.record())
        self.assertEqual(actor['pid'], 2)
        self.assertEqual(calls, ['departed', 'abort-record', ('start', 'org.gnome.Calendar')])
        self.assertEqual(evidence['signal'], 6)

    def test_any_other_departure_fails(self):
        for changes in ({'signal': 11}, {'app_messages': ['Bail out! something else']},
                        {'exe': '/usr/bin/gnome-contacts'}):
            with self.subTest(changes=changes), self.assertRaises(RuntimeError):
                self.run_after_delete(self.record(**changes))

    def test_empty_coredump_still_matches(self):
        # This image's journal carries no coredump backtraces (empty
        # coredump_message on real runs): the crashing process's own
        # stderr assertion plus exe and SIGABRT is the whole signature.
        actor, evidence, calls = self.run_after_delete(self.record(coredump_message=''))
        self.assertEqual(actor['pid'], 2)
        self.assertEqual(evidence['signal'], 6)

    def test_a_calendar_that_stays_fails(self):
        class Alive:
            def await_state(self, label, read, predicate, timeout=10):
                if not predicate(read()):
                    raise TimeoutError(label)
            def guest(self, domain, operation, **arguments):
                return {'original_process_departed': False}
        with self.assertRaises(TimeoutError):
            core_apps_data._calendar_after_delete(Alive(), {'pid': 1}, 'calendar-local')


class CalendarMonitorAbort(unittest.TestCase):
    """Run 46384884068: Calendar 51 aborted on its first search after launch."""

    MESSAGE = ('GcalCalendarMonitor:ERROR:../gnome-calendar/src/core/gcal-calendar-monitor.c:898:'
               + core_apps_data.CALENDAR_MONITOR_ABORT)

    def run_after_monitor_abort(self, record):
        calls = []
        class Fake:
            def await_state(self, label, read, predicate, timeout=10):
                value = read()
                if not predicate(value):
                    raise TimeoutError(label)
                return value
            def guest(self, domain, operation, **arguments):
                calls.append(operation)
                if operation == 'departed':
                    return {'original_process_departed': True}
                return {'ready': True, 'record': record}
            def start(self, app_id, search_name):
                calls.append(('start', app_id))
                return {'id': app_id, 'pid': 2}
        actor, evidence = core_apps_data._calendar_after_monitor_abort(Fake(), {'pid': 1}, 'calendar-local')
        return actor, evidence, calls

    def record(self, **changes):
        value = {'exe': '/usr/bin/gnome-calendar', 'signal': 6, 'app_messages': ['**', self.MESSAGE],
                 'coredump_message': '#5 0x55 gcal_calendar_monitor_set_range (gnome-calendar + 0x7547c)'}
        value.update(changes)
        return value

    def test_the_monitor_abort_starts_a_fresh_calendar(self):
        actor, evidence, calls = self.run_after_monitor_abort(self.record())
        self.assertEqual(actor['pid'], 2)
        self.assertEqual(calls, ['departed', 'abort-record', ('start', 'org.gnome.Calendar')])
        self.assertEqual(evidence['signal'], 6)

    def test_any_other_departure_fails(self):
        for changes in ({'signal': 11}, {'app_messages': ['Bail out! something else']},
                        {'exe': '/usr/bin/gnome-contacts'},
                        {'app_messages': ['**', CalendarDeleteAbort.MESSAGE]}):
            with self.subTest(changes=changes), self.assertRaises(RuntimeError):
                self.run_after_monitor_abort(self.record(**changes))

    def test_a_calendar_that_stays_fails(self):
        class Alive:
            def await_state(self, label, read, predicate, timeout=10):
                if not predicate(read()):
                    raise TimeoutError(label)
            def guest(self, domain, operation, **arguments):
                return {'original_process_departed': False}
        with self.assertRaises(TimeoutError):
            core_apps_data._calendar_after_monitor_abort(Alive(), {'pid': 1}, 'calendar-local')


class GuestEdsContactsExport(unittest.TestCase):
    """The guest's EDS contacts read against the bindings the image carries.

    The guest image ships evolution-data-server 3.62, whose EBookContacts
    has no VCardFormat: EDS 3.60 replaced it and the format argument of
    e_vcard_to_string with VCardVersion and e_vcard_convert_to_string.
    Run 48211350771 died on the old reference with AttributeError on its
    first contact. The guest module cannot import the real GI stack in
    this sandbox, so the read is driven against a stub whose surface is
    the 3.62 one: VCardVersion present, VCardFormat absent, and
    e_vcard_to_string taking no format argument.

    The stub's VCardVersion models the real PyGObject surface for
    digit-leading enum members: they exist only under their literal
    names ('21', '30', '40'), reached through getattr. The '_30'
    spelling does not exist — run 48244928597's guest raised
    "type object 'VCardVersion' has no attribute '_30'. Did you mean:
    '30'?" on every eds op, against a previous stub that invented the
    '_30' attribute and so passed against the wrong model.
    """

    NONCE = 'cafef00d'

    @staticmethod
    def vcard_version_stub():
        # The real binding's surface: digit-leading members under their
        # literal names only, so VCardVersion._30 raises AttributeError
        # exactly as the guest's does and getattr(..., "30") resolves.
        return type("VCardVersion", (), {"21": 21, "30": 30, "40": 40})

    @staticmethod
    def guest_module():
        spec = importlib.util.spec_from_file_location(
            'core_data_guest', ROOT / 'packaging/marlin/vm-lane/core-apps/data.py')
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        return module

    def run_eds(self):
        guest = self.guest_module()
        nonce = self.NONCE
        converted = []

        VCardVersion = self.vcard_version_stub()

        class Contact:
            def get_const(self, field):
                # The real PyGObject returns a raw pointer integer for
                # these fields (run 48944140730: full_name and uid read
                # back as 94227310085984-style addresses); a stub
                # returning strings would pass a reader that trusts
                # get_const, which is how this failure shipped.
                return {1: 94227310087984, 4: 94227310085984}[field]

            def to_string(self):
                raise AssertionError('the 3.62 export takes a version, not a format')

            def convert_to_string(self, version):
                converted.append(version)
                return ('BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Test Person\r\n'
                        'UID:uid-1\r\nNOTE:' + nonce + '\r\nEND:VCARD\r\n')

        class ContactField:
            UID, FULL_NAME = 1, 4

        ebook_contacts = types.SimpleNamespace(VCardVersion=VCardVersion, ContactField=ContactField)

        class BookClient:
            @staticmethod
            def connect_sync(source, timeout, cancellable):
                return BookClient()

            def get_contacts_sync(self, query, cancellable):
                return True, [Contact()]

        ebook = types.SimpleNamespace(BookClient=BookClient)

        class Error(Exception):
            pass

        glib = types.SimpleNamespace(Error=Error)
        gio = types.SimpleNamespace(BusType=types.SimpleNamespace(SESSION=1),
                                    bus_get_sync=lambda *args: object())
        repository = types.SimpleNamespace(Gio=gio, GLib=glib, EBook=ebook,
                                           EBookContacts=ebook_contacts)
        gi = types.SimpleNamespace(require_version=lambda *args: None, repository=repository)
        row = {'uid': 'system-address-book', 'enabled': True, 'backend': 'local'}
        guest._sources = lambda kind: [(object(), row)]
        guest._owner = lambda bus, name: {'name': name, 'available': True}
        with mock.patch.dict(sys.modules, {'gi': gi, 'gi.repository': repository}):
            result = guest._eds('contacts', self.NONCE, 'system-address-book')
        return result, converted

    def test_the_stub_models_the_real_vcard_version_surface(self):
        # Pin the model itself: a stub that grows a '_30' attribute
        # would pass the export test against a surface the guest does
        # not have, which is how run 48244928597's failure shipped.
        stub = self.vcard_version_stub()
        self.assertEqual(getattr(stub, "30"), 30)
        with self.assertRaises(AttributeError):
            stub._30

    def test_vcard_field_reads_folded_and_parameterised_lines(self):
        guest = self.guest_module()
        raw = ("BEGIN:VCARD\r\nVERSION:3.0\r\nFN:Native Contact\r\n"
               " 4355102a\r\nUID;TYPE=home:pas-id-1\r\nEND:VCARD\r\n")
        self.assertEqual(guest._vcard_field(raw, "FN"), "Native Contact4355102a")
        self.assertEqual(guest._vcard_field(raw, "UID"), "pas-id-1")
        self.assertIsNone(guest._vcard_field(raw, "EMAIL"))

    def test_the_contacts_read_exports_each_contact_as_vcard_30(self):
        result, converted = self.run_eds()
        self.assertTrue(result['available'])
        self.assertEqual(converted, [30])
        self.assertEqual(len(result['records']), 1)
        self.assertEqual(result['records'][0]['uid'], 'uid-1')
        self.assertEqual(result['records'][0]['full_name'], 'Test Person')
        self.assertIn(self.NONCE, result['records'][0]['payload'])


class ContactsInAppImportCancel(unittest.TestCase):
    """Runs 48944140730 and 48953847090: the installed Contacts desktop
    file declares no MimeType and no file argument, so GIO falls back to
    Text Editor for an exported .vcf and the default-handler import
    premise cannot hold. Contacts imports only through its in-app Import
    action, so the leg drives that path: menu, chooser, consent dialog
    showing the contact's name, Cancel, and EDS unchanged."""

    NAME = "Edited Contact nonce"
    UID = "uid-1"
    ITEM = "Import From File\N{HORIZONTAL ELLIPSIS}"

    def run_import(self, item=ITEM, item_reads=1, consent_name=NAME, eds_uid=UID):
        """Drive the step against Contacts 51.0's names. The menu item shows
        from the `item_reads`th read after the menu opens; the main window
        behind the dialog lists the contact and has a Cancel of its own."""
        case = self
        calls = self.calls = []
        name = self.NAME
        main = [node("Main Menu", "button", [0, 1]), node(name, "label", [0, 2]),
                node("Cancel", "push button", [0, 3])]
        dialog = [node("Import Contacts", "dialog", [0, 4]),
                  node("Cancel", "push button", [0, 4, 0]),
                  node("Import", "push button", [0, 4, 1]),
                  node(consent_name, "label", [0, 4, 2])]

        class Desktop:
            fixture = "/fixture"
            stage, reads = "main", 0

            def tree(self, actor):
                if self.stage == "menu":
                    self.reads += 1
                    if self.reads >= item_reads:
                        return {"nodes": main + [node(item, "menu item", [0, 5])]}
                return {"nodes": main + (dialog if self.stage == "consent" else [])}

            def press(self, actor, name, role=None):
                calls.append(("press", name, role))
                if name == "Main Menu":
                    self.stage = "menu"

            def press_observed(self, actor, tree, node):
                case.assertIn(node, tree["nodes"])
                calls.append(("press_observed", node["name"], node["path"]))

            def choose_file(self, actor, path, cancel_first=False):
                calls.append(("choose_file", path, cancel_first))
                self.stage = "consent"
                return {"chooser": "picked"}

            def observe(self, label, actor):
                return self.tree(actor)

            def select(self, actor):
                calls.append(("select",))

            def guest(self, domain, operation, **kwargs):
                calls.append(("guest", domain, operation, kwargs))
                return {"available": True, "service": {"available": True},
                        "registry": {"available": True},
                        "records": [{"full_name": name, "uid": eds_uid, "payload": "FN:" + name}]}

            def await_state(self, label, read, predicate, timeout=10):
                case.assertIn(timeout, (10, 30, 180))
                for _ in range(5):
                    value = read()
                    if predicate(value):
                        return value
                raise TimeoutError(label)

        return core_apps_data._contacts_in_app_import_cancel(
            Desktop(), {"id": "org.gnome.Contacts"}, "data/contacts-export.vcf",
            "contacts", name, "system-address-book", self.UID)

    def test_import_goes_through_the_menu_and_chooser_not_a_default_handler(self):
        result = self.run_import()
        self.assertEqual(result["import_path"], "in-app")
        self.assertEqual(self.calls[:5], [
            ("press", "Main Menu", "button"),
            ("press", self.ITEM, "menu item"),
            ("choose_file", "/fixture/data/contacts-export.vcf", False),
            # The dialog's Cancel, not the one in the window behind it.
            ("press_observed", "Cancel", [0, 4, 0]),
            ("select",)])
        self.assertEqual(self.calls[5][:3], ("guest", "data", "eds"))

    def test_menu_item_mapped_only_on_a_later_read_is_awaited(self):
        self.run_import(item_reads=3)
        self.assertIn(("press", self.ITEM, "menu item"), self.calls)

    def test_the_old_import_name_alone_fails(self):
        with self.assertRaisesRegex(TimeoutError, "contacts-import-menu-item"):
            self.run_import(item="Import\N{HORIZONTAL ELLIPSIS}")
        self.assertEqual(self.calls, [("press", "Main Menu", "button")])

    def test_consent_must_name_the_contact_inside_the_dialog(self):
        with self.assertRaisesRegex(TimeoutError, "contacts-real-default-import-consent"):
            self.run_import(consent_name="Somebody Else")
        self.assertFalse(any(call[0] == "press_observed" for call in self.calls))

    def test_a_changed_address_book_after_cancel_fails(self):
        with self.assertRaisesRegex(TimeoutError, "contacts-default-import-cancel-unchanged"):
            self.run_import(eds_uid="uid-2")


class ContactsAddressBookChoice(unittest.TestCase):
    """Run 51315164782: the CardDAV source also matched the local book's row
    ("existing local addressbook preference not unique: 2"). Contacts 51.0
    format_persona_store_name shows "Local Address Book" for the
    system-address-book store only, and any other source's own name."""

    LOCAL = {'uid': 'system-address-book', 'name': 'Personal'}
    REMOTE = {'uid': 'tuna-carddav', 'name': 'Tuna CardDAV'}

    class Chosen(Exception):
        pass

    def choose(self, source, names, setup):
        rows = [node(name, 'list item', [0, 9, index]) for index, name in enumerate(names)]
        if setup:
            nodes = [node('Contacts Setup', 'dialog', [0])] + rows
        else:
            nodes = [node('Main Menu', 'toggle button', [0, 1]),
                     node('Preferences', 'menu item', [0, 2])] + rows
        desktop = Desktop(nodes)

        def click_path(actor, path):
            raise self.Chosen(next(row['name'] for row in rows if row['path'] == list(path)))
        desktop.click_path = click_path
        with self.assertRaises(self.Chosen) as chosen:
            core_apps_data._contacts_setup(desktop, {'id': 'org.gnome.Contacts'}, source)
        return str(chosen.exception)

    def test_each_source_picks_its_own_row(self):
        for setup in (False, True):
            for alias in ('Local Address Book', 'On This Computer'):
                names = [alias, 'Tuna CardDAV']
                with self.subTest(setup=setup, alias=alias):
                    self.assertEqual(self.choose(self.REMOTE, names, setup), 'Tuna CardDAV')
                    self.assertEqual(self.choose(self.LOCAL, names, setup), alias)

    def test_two_rows_sharing_the_wanted_name_still_fail(self):
        for setup in (False, True):
            for source, name in ((self.REMOTE, 'Tuna CardDAV'), (self.LOCAL, 'Local Address Book')):
                with self.subTest(setup=setup, name=name), \
                        self.assertRaisesRegex(RuntimeError, 'not unique: 2'):
                    self.choose(source, [name, name], setup)

class DataLegJourneys(unittest.TestCase):
    """Two legs run this domain, and each drives only its own applications."""

    def run_leg(self, assigned, fail=None):
        ran, retained = [], []
        desktop = types.SimpleNamespace(
            assigned=sorted(assigned), guest=lambda domain, operation, **arguments: {},
            await_state=lambda *args, **options: {}, retain=lambda label, value: retained.append((label, value)),
            result=lambda actor, *args, **options: {'app': {'app_id': actor['id']}})

        def journey(name, app, value):
            def run(*args):
                ran.append(name)
                if name == fail:
                    raise RuntimeError('stopped')
                return value or {'app': {'app_id': app}}
            return mock.patch.object(core_apps_data, name, run)
        editor = ({}, {'id': 'org.gnome.TextEditor'})
        with journey('_files', 'org.gnome.Nautilus', None), journey('_editor', 'org.gnome.TextEditor', editor), \
                journey('_console', 'org.gnome.Console', None), journey('_calendar', 'org.gnome.Calendar', None), \
                journey('_contacts', 'org.gnome.Contacts', None):
            if fail:
                with self.assertRaisesRegex(RuntimeError, 'stopped'):
                    core_apps_data.run(desktop)
                return ran, dict(retained)['data-required-operation-incomplete']
            result = core_apps_data.run(desktop)
        return ran, [row['app']['app_id'] for row in result]

    def test_the_data_leg_leaves_calendar_to_its_own_leg(self):
        apps = core_apps_legs.LEGS['data']['apps']
        ran, completed = self.run_leg(apps)
        self.assertEqual(ran, ['_files', '_editor', '_console', '_contacts'])
        self.assertEqual(sorted(completed), sorted(apps))

    def test_the_calendar_leg_drives_only_calendar(self):
        self.assertEqual(self.run_leg(core_apps_legs.LEGS['calendar']['apps']),
                         (['_calendar'], ['org.gnome.Calendar']))

    def test_a_failed_leg_reports_only_its_own_applications_as_not_exercised(self):
        _, record = self.run_leg(core_apps_legs.LEGS['data']['apps'], fail='_editor')
        self.assertEqual(record['app_id'], 'org.gnome.TextEditor')
        self.assertEqual([row['app_id'] for row in record['not_exercised']],
                         ['org.gnome.Console', 'org.gnome.Contacts'])
        self.assertEqual(record['completed_app_ids'], ['org.gnome.Nautilus'])


if __name__ == '__main__':
    unittest.main()
