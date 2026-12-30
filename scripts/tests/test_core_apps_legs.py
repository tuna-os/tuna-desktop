"""Native Core legs: the partition, each leg's own share, the join verdict and its CI wiring.

Pure host logic only. Nothing here boots a VM or qualifies an application.
"""
import contextlib
import copy
import fnmatch
import importlib.machinery
import importlib.util
import io
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'scripts' / 'lib'))
sys.path.insert(0, str(ROOT / 'packaging/marlin/vm-lane/tuna-native-session'))
import core_apps
import core_apps_legs as legs
import vm_native_desktop
import vm_shell_gates

_spec = importlib.util.spec_from_file_location(
    'core_apps_legs_guest', ROOT / 'packaging/marlin/vm-lane/core-apps/guest.py')
guest = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(guest)

_ledger_loader = importlib.machinery.SourceFileLoader('core_apps_legs_ledger', str(ROOT / 'scripts/tuna-ledger'))
ledger = importlib.util.module_from_spec(importlib.util.spec_from_loader(_ledger_loader.name, _ledger_loader))
_ledger_loader.exec_module(ledger)

COMMIT, IMAGE, PACKAGE, RUN = 'a' * 40, 'sha256:' + 'b' * 64, 'c' * 64, '4242'
MATRIX_IDS = {'V-CORE-APPS', 'V-CORE-APPS-BASIC', 'V-CORE-APPS-DATA', 'V-CORE-APPS-MEDIA',
              'V-CORE-APPS-SYSTEM', 'V-CORE-APPS-WEB',
              'V-CORE-APPS-CALENDAR', 'V-CORE-APPS-AUTOTZ'}


def metadata(**changes):
    return {'schema': 1, 'commit': COMMIT, 'capture_commit': COMMIT, 'built_tree': 'd' * 40,
            'required_source_inputs_sha256': 'e' * 64, 'image_id': IMAGE,
            'base_image': 'ghcr.io/tuna-os/marlin:gnome@sha256:' + 'f' * 64,
            'package_sha256': PACKAGE, 'member_sha256': {'/usr/bin/tuna-compositor': '1' * 64},
            'installed_signed_release_qualified': False} | changes


def inventory(apps=None):
    apps = guest.APP_PACKAGES if apps is None else apps
    return {'apps': {app: {'app_id': app, 'package': package, 'version': '51.0-1',
                           'desktop_sha256': '2' * 64, 'desktop_name': app}
                     for app, package in apps.items()},
            'installation': {'source_commit': COMMIT, 'after': {}},
            'observer_sha256': {'/usr/libexec/tuna-core-apps/guest.py': '3' * 64}}


def leg_receipt(leg, *, source=None, installed=None, completed=None, timezone='default',
                assertions=None, run_id=RUN):
    installed = inventory() if installed is None else installed
    if completed is None:
        completed = list(legs.LEGS[leg]['apps'])
    if timezone == 'default':
        timezone = {'qualified': True} if leg == legs.TIMEZONE_LEG else None
    if assertions is None:
        assertions = {'V-GDM-LOGIN': True, 'V-PANEL': True, legs.LEG_ASSERTION: True, 'V-NOPANIC': True}
    return legs.receipt(leg, metadata() if source is None else source, installed, completed, timezone,
                        assertions, run={'run_id': run_id, 'run_attempt': '1'})


def all_receipts(**per_leg):
    return [leg_receipt(leg, **per_leg.get(leg, {})) for leg in legs.LEGS]


def join(rows, **changes):
    arguments = {'commit': COMMIT, 'image_id': IMAGE, 'package_sha256': PACKAGE, 'run_id': RUN,
                 'jobs': {'core-apps-image': 'success', 'core-apps-leg': 'success'}} | changes
    return legs.join(rows, **arguments)


def ledger_passes(verdict):
    """What scripts/tuna-ledger admits from the join's assertions file."""
    with tempfile.TemporaryDirectory() as scratch:
        path = Path(scratch) / 'assertions.txt'
        path.write_text('\n'.join(legs.assertion_lines(verdict)) + '\n')
        return ledger.load_assertions([str(path)])


class ErrorReceipt(unittest.TestCase):
    """The guest failure record: sites and returncode, plus the failed
    child's bounded stderr tail — run 47981407963's EDS record kept the
    first two and dropped why the child exited 1."""

    def receipt(self, error):
        return guest.error_receipt(error, ['data', 'eds'])

    def test_called_process_error_keeps_its_stderr_tail(self):
        error = subprocess.CalledProcessError(1, ['eds-child'], stderr='registry not ready\n')
        receipt = self.receipt(error)
        self.assertEqual(receipt['returncode'], 1)
        self.assertEqual(receipt['stderr'], 'registry not ready')

    def test_stderr_is_bounded_to_its_tail(self):
        error = subprocess.CalledProcessError(1, ['eds-child'], stderr='x' * 3000 + 'the reason')
        receipt = self.receipt(error)
        self.assertEqual(len(receipt['stderr']), 2000)
        self.assertTrue(receipt['stderr'].endswith('the reason'))

    def test_bytes_stderr_is_decoded(self):
        error = subprocess.CalledProcessError(1, ['eds-child'], stderr=b'source registry exited\n')
        self.assertEqual(self.receipt(error)['stderr'], 'source registry exited')

    def test_no_stderr_no_field(self):
        for error in (subprocess.CalledProcessError(1, ['eds-child']),
                      subprocess.CalledProcessError(1, ['eds-child'], stderr='  \n'),
                      RuntimeError('plain failure')):
            receipt = self.receipt(error)
            self.assertNotIn('stderr', receipt)
            self.assertEqual(receipt['exception_type'], type(error).__name__)


class Partition(unittest.TestCase):
    def test_every_installed_application_lands_in_exactly_one_leg(self):
        shares = legs.partition(guest.APP_PACKAGES)
        self.assertEqual(list(shares), list(legs.LEGS))
        placed = [app for share in shares.values() for app in share]
        self.assertEqual(len(placed), 28)
        self.assertEqual(sorted(placed), sorted(guest.APP_PACKAGES))
        self.assertEqual(len(set(placed)), len(placed))
        for leg, share in shares.items():
            self.assertEqual(share, sorted(legs.LEGS[leg]['apps']))
        self.assertEqual({leg: len(share) for leg, share in shares.items()},
                         {'basic': 5, 'data': 4, 'calendar': 1, 'media': 5, 'system': 6, 'web': 7})

    def test_calendar_has_its_own_boot_of_the_data_domain(self):
        # Run 51881180048: Calendar alone took over 1223 of the leg's 2400 s,
        # more than Files, Text Editor and Console together (1170 s).
        self.assertEqual(legs.LEGS['calendar'], {'domains': ('data',), 'apps': ('org.gnome.Calendar',)})
        self.assertEqual(legs.LEGS['data'], {'domains': ('data',), 'apps': (
            'org.gnome.Nautilus', 'org.gnome.TextEditor', 'org.gnome.Console', 'org.gnome.Contacts')})

    def test_only_the_data_domain_may_run_in_two_legs(self):
        table = copy.deepcopy(legs.LEGS)
        table['media']['domains'] = ('media', 'basic')
        with self.assertRaisesRegex(ValueError, 'every native Core domain'):
            legs.owners(table)

    def test_unknown_installed_application_fails(self):
        with self.assertRaisesRegex(ValueError, 'no native Core leg: org.gnome.Unknown'):
            legs.partition([*guest.APP_PACKAGES, 'org.gnome.Unknown'])

    def test_declared_application_that_is_not_installed_fails(self):
        installed = [app for app in guest.APP_PACKAGES if app != 'org.gnome.Maps']
        with self.assertRaisesRegex(ValueError, 'not installed: org.gnome.Maps'):
            legs.partition(installed)

    def test_repeated_installed_application_fails(self):
        with self.assertRaisesRegex(ValueError, 'repeats an application: org.gnome.Loupe'):
            legs.partition([*guest.APP_PACKAGES, 'org.gnome.Loupe'])

    def test_table_must_itself_be_a_partition(self):
        table = copy.deepcopy(legs.LEGS)
        table['data']['apps'] += ('org.gnome.Loupe',)
        with self.assertRaisesRegex(ValueError, 'two legs: org.gnome.Loupe'):
            legs.owners(table)
        table = copy.deepcopy(legs.LEGS)
        del table['media']
        with self.assertRaisesRegex(ValueError, 'every native Core domain'):
            legs.owners(table)
        table = copy.deepcopy(legs.LEGS)
        table['web']['domains'] = ('web',)
        table['basic']['domains'] = ('basic', 'autotz')
        with self.assertRaisesRegex(ValueError, 'one GeoClue fixture'):
            legs.owners(table)

    def test_each_leg_declares_what_its_domain_modules_actually_launch(self):
        # A leg's applications are the ones its own host domain modules start;
        # no domain module is left without a leg.
        for leg, spec in legs.LEGS.items():
            source = ''.join((ROOT / 'scripts/lib' / ('core_apps_' + domain + '.py')).read_text()
                             for domain in spec['domains'])
            for app in spec['apps']:
                with self.subTest(leg=leg, app=app):
                    self.assertRegex(source, r'\.start\(\s*["\']' + re.escape(app) + r'["\']')
        modules = {path.stem.removeprefix('core_apps_')
                   for path in (ROOT / 'scripts/lib').glob('core_apps_*.py')} - {'legs'}
        self.assertEqual(modules, set(legs.DOMAINS))


class LegRun(unittest.TestCase):
    """Desktop.run drives only its leg's domains and owes exactly its share."""

    def desktop(self, leg, complete):
        desktop = core_apps.Desktop.__new__(core_apps.Desktop)
        desktop.leg, desktop.assigned, desktop.timezone = leg, None, None
        desktop.metadata = {'commit': COMMIT, 'member_sha256': {'/usr/bin/tuna-compositor': '1' * 64,
                                                                '/usr/bin/tuna-shell-gtk': '4' * 64}}
        desktop._observer_members = {'/usr/libexec/tuna-core-apps/guest.py': '3' * 64}
        desktop._results, desktop._actors, desktop._uncertain = [], {}, None
        desktop.retained, desktop.calls, desktop.ran = [], [], []
        installed = inventory()
        installed |= {'fixture': '/home/tuna-test/tuna-core-apps/x', 'observer_sha256': desktop._observer_members,
                      'installation': {'source_commit': COMMIT, 'observer_sha256': desktop._observer_members,
                                       'after': {row['package']: row['version']
                                                 for row in installed['apps'].values()}},
                      'identity': {'compositor': {'exe': '/usr/bin/tuna-compositor', 'exe_sha256': '1' * 64},
                                   'shell': {'exe': '/usr/bin/tuna-shell-gtk', 'exe_sha256': '4' * 64}},
                      'content_controls': {'web': {'prepared': {'marker': 'm'}, 'endpoint': {'url': 'u'}}}}

        def guest_call(domain, operation, **arguments):
            desktop.calls.append((domain, operation))
            return installed if (domain, operation) == ('desktop', 'prepare') else {'prepared': True}
        desktop.guest = guest_call
        desktop.retain = lambda label, value: desktop.retained.append(label)

        def module(name):
            domain = name.removeprefix('core_apps_')

            def run(current, **options):
                desktop.ran.append(domain)
                if domain == 'autotz':
                    return {'qualified': True}
                for app in complete(domain):
                    current._results.append({'app': {'app_id': app}})
            return SimpleNamespace(run=run)
        self.modules = patch.object(core_apps.importlib, 'import_module', side_effect=module)
        return desktop

    @staticmethod
    def own(leg):
        """What `leg`'s domain modules complete: the leg's applications."""
        return lambda domain: legs.LEGS[leg]['apps']

    def test_each_leg_runs_only_its_domains_and_completes_its_share(self):
        for leg, spec in legs.LEGS.items():
            with self.subTest(leg=leg):
                desktop = self.desktop(leg, self.own(leg))
                with self.modules:
                    result = desktop.run()
                self.assertEqual(desktop.ran, list(spec['domains']))
                self.assertEqual(result['leg'], leg)
                self.assertEqual(result['assigned_apps'], sorted(spec['apps']))
                self.assertEqual([row['app']['app_id'] for row in result['apps']], list(spec['apps']))
                self.assertEqual(result['automatic_timezone'],
                                 {'qualified': True} if leg == 'web' else None)
                # The shared GeoClue source is owned only by the web+timezone boot.
                self.assertEqual(('autotz', 'fixture-prepare') in desktop.calls, leg == 'web')
                self.assertEqual(('autotz', 'restore') in desktop.calls, leg == 'web')
                self.assertEqual(desktop.calls[-1], ('desktop', 'finish'))

    def test_leg_missing_one_of_its_applications_fails(self):
        desktop = self.desktop('system', lambda domain: legs.LEGS['system']['apps'][:-1])
        with self.modules, self.assertRaisesRegex(RuntimeError, 'Core matrix incomplete'):
            desktop.run()
        self.assertIn('incomplete-core-apps-matrix', desktop.retained)
        self.assertNotIn('core-apps-component-results', desktop.retained)

    def test_leg_completing_an_application_twice_or_outside_its_share_fails(self):
        apps = legs.LEGS['basic']['apps']
        for complete in (lambda domain: (*apps, apps[0]),
                         lambda domain: (*apps, 'org.gnome.Maps')):
            desktop = self.desktop('basic', complete)
            with self.modules, self.assertRaisesRegex(RuntimeError, 'Core matrix incomplete'):
                desktop.run()

    def test_failed_leg_names_its_cause_and_the_applications_it_left_open(self):
        desktop = self.desktop('data', self.own('data'))
        cause = 'actual readiness absolute deadline expired: normal-launch-org.gnome.TextEditor;\n last read'

        def stop(current):
            current._actors = {app: {} for app in ('org.gnome.Nautilus', 'org.gnome.TextEditor')}
            current._results.append({'app': {'app_id': 'org.gnome.Nautilus'}})
            raise TimeoutError(cause + ' x' * 2000)
        with patch.object(core_apps.importlib, 'import_module', return_value=SimpleNamespace(run=stop)), \
                self.assertRaises(RuntimeError) as raised:
            desktop.run()
        message = str(raised.exception)
        self.assertIn('Core matrix incomplete: TimeoutError: actual readiness absolute deadline expired: '
                      'normal-launch-org.gnome.TextEditor; last read', message)
        self.assertIn('1 of 4 applications completed', message)
        self.assertIn('opened but not completed: org.gnome.TextEditor', message)
        # One bounded assertions.txt row.
        self.assertNotIn('\n', message)
        self.assertLess(len(message), 1000)

    def incomplete(self, observation=None):
        """The leg's row for a readiness timeout that last saw `observation`."""
        desktop = self.desktop('web', self.own('web'))
        failure = TimeoutError('actual readiness absolute deadline expired: clocks-real-alarm-config')
        if observation is not None:
            failure.last_observation = observation
        return desktop._incomplete(failure, [])

    PLAIN = ('actual Core matrix incomplete: TimeoutError: actual readiness absolute deadline expired: '
             'clocks-real-alarm-config (before any application was assigned)')
    RETAINED = '; original failure evidence retained'

    @staticmethod
    def shown(role, name, **changes):
        return {'role': role, 'name': name, 'showing': True, 'text': None} | changes

    def test_failed_wait_names_what_was_on_screen_dialogs_first(self):
        message = self.incomplete({'nodes': [
            self.shown('frame', 'Clocks'), self.shown('panel', ''), self.shown('panel', None),
            self.shown('label', 'Hidden', showing=False), self.shown('text', 'Title', text='typed value'),
            self.shown('label', 'two\nlines'), self.shown('frame', 'Clocks'),
            self.shown('dialog', 'New Alarm')]})
        self.assertEqual(message, self.PLAIN + '; last on screen: dialog "New Alarm", frame "Clocks", '
                                               'text "Title", label "two lines"' + self.RETAINED)

    def test_on_screen_summary_never_carries_a_password_field(self):
        message = self.incomplete({'nodes': [
            self.shown('password text', 'secret-name', text='secret-text'), self.shown('frame', 'Clocks')]})
        self.assertNotIn('secret', message)
        self.assertIn('last on screen: frame "Clocks"', message)
        self.assertEqual(self.incomplete({'nodes': [self.shown('password text', 'secret-name')]}),
                         self.PLAIN + self.RETAINED)

    def test_on_screen_summary_is_one_bounded_line(self):
        message = self.incomplete({'nodes': [self.shown('label', 'row %d\n' % n) for n in range(500)]})
        summary = message.removeprefix(self.PLAIN + '; ').removesuffix(self.RETAINED)
        self.assertNotIn('\n', message)
        self.assertGreater(len(summary), 500)
        self.assertLessEqual(len(summary), 600)

    def test_failure_without_an_observed_tree_keeps_its_row(self):
        # await_state also polls state, counts and file rows, which hold no tree.
        for observation in (None, {'nodes': 3}, {'nodes': []}, {'locked': False}, [{'path': 'x'}]):
            with self.subTest(observation=observation):
                self.assertEqual(self.incomplete(observation), self.PLAIN + self.RETAINED)

    def test_leg_that_fails_before_its_assignment_says_so(self):
        desktop = self.desktop('data', self.own('data'))
        desktop._observer_members = {'/usr/libexec/tuna-core-apps/guest.py': '9' * 64}
        with self.modules, self.assertRaisesRegex(
                RuntimeError, 'observers differ from admitted image/source.*'
                              'before any application was assigned'):
            desktop.run()

    def test_failed_restoration_names_the_operation_and_its_cause(self):
        for stopped in (False, True):
            with self.subTest(consumer_failed_first=stopped):
                desktop = self.desktop('data', (lambda domain: ()) if stopped else self.own('data'))
                answer = desktop.guest
                evidence = {}

                def guest_call(domain, operation, **arguments):
                    if (domain, operation) == ('basic', 'cleanup'):
                        raise RuntimeError('fixture still mounted:\n /run/x' + ' y' * 2000)
                    return answer(domain, operation, **arguments)
                desktop.guest = guest_call
                desktop.retain = evidence.__setitem__
                with self.modules, self.assertRaises(RuntimeError) as raised:
                    desktop.run()
                message = str(raised.exception)
                self.assertIn('owned fixture restoration failed: '
                              'basic cleanup: RuntimeError: fixture still mounted: /run/x', message)
                self.assertEqual('Core matrix incomplete' in message, stopped)
                self.assertNotIn('\n', message)
                self.assertLess(len(message), 1500)
                errors = evidence['core-apps-owned-fixture-retirement']['cleanup_errors']
                self.assertEqual([row['operation'] for row in errors], ['cleanup'])
                self.assertIn('fixture still mounted', errors[0]['failure_message'])

    def test_leg_that_leaves_an_application_out_names_what_it_owed_and_completed(self):
        desktop = self.desktop('system', lambda domain: legs.LEGS['system']['apps'][:-1])
        with self.modules, self.assertRaises(RuntimeError) as raised:
            desktop.run()
        owed, completed = str(raised.exception).split('; completed ')
        self.assertIn('org.gnome.baobab', owed)
        self.assertNotIn('org.gnome.baobab', completed)
        self.assertIn('org.gnome.Logs', completed)

    def test_one_line_is_one_bounded_line(self):
        self.assertEqual(legs.one_line('a\n\tb  c', 5), 'a b c')
        self.assertEqual(legs.one_line('abcdef', 5), 'abcde...')

    def test_desktop_requires_a_declared_leg(self):
        for leg in (None, 'everything'):
            with self.assertRaisesRegex(ValueError, 'declared native Core leg required'):
                core_apps.Desktop(None, None, '/nonexistent', metadata(), None, leg=leg)
        with self.assertRaises(TypeError):
            core_apps.Desktop(None, None, '/nonexistent', metadata(), None)


class LegBudget(unittest.TestCase):
    """A leg killed at the job limit leaves no receipt; it stops itself first."""

    APP = 'org.gnome.Nautilus'

    def run_leg(self, journey, leg='data'):
        """Run a leg whose guest actions each take a second of a fake clock."""
        desktop = LegRun().desktop(leg, lambda domain: ())
        del desktop.guest
        self.now, self.actions, self.evidence = 100.0, [], {}
        desktop.nonce, desktop._action, desktop._deadline = 'n' * 32, 'core-apps', None
        desktop.retain = self.evidence.__setitem__
        installed = inventory()
        members = desktop._observer_members
        installed |= {'fixture': '/f', 'observer_sha256': members, 'identity': {
            'compositor': {'exe': '/usr/bin/tuna-compositor', 'exe_sha256': '1' * 64},
            'shell': {'exe': '/usr/bin/tuna-shell-gtk', 'exe_sha256': '4' * 64}},
            'installation': {'source_commit': COMMIT, 'observer_sha256': members,
                             'after': {row['package']: row['version'] for row in installed['apps'].values()}}}

        def execute(current, action, arguments, label, request):
            self.now += 1
            self.actions.append(label)
            return installed if label == 'guest-desktop-prepare' else {'ready': False, 'nodes': []}

        def sleep(seconds):
            self.now += seconds
        clock = SimpleNamespace(monotonic=lambda: self.now, sleep=sleep)
        failure, printed = None, io.StringIO()
        with patch.object(core_apps, 'time', clock), patch.object(vm_native_desktop, 'time', clock), \
                patch.object(vm_native_desktop.NativeDesktop, '_execute', execute), \
                patch.object(core_apps.importlib, 'import_module', return_value=SimpleNamespace(run=journey)), \
                contextlib.redirect_stdout(printed):
            try:
                desktop.run()
            except RuntimeError as error:
                failure = str(error)
        self.printed = printed.getvalue()
        return failure

    def spend(self, seconds=core_apps.LEG_BUDGET_SECONDS):
        self.now += seconds

    def complete(self, desktop):
        desktop._results += [{'app': {'app_id': app}} for app in desktop.assigned]

    def test_budget_not_reached_changes_nothing(self):
        def journey(desktop):
            self.spend(core_apps.LEG_BUDGET_SECONDS - 10)
            desktop.await_state('late', lambda: desktop.guest('data', 'eds'), lambda row: True)
            self.complete(desktop)
        self.assertIsNone(self.run_leg(journey))
        self.assertIn('core-apps-component-results', self.evidence)

    def test_exhausted_inside_a_wait_reports_and_still_cleans_up(self):
        def journey(desktop):
            desktop._actors[self.APP] = {'id': self.APP}
            self.spend(core_apps.LEG_BUDGET_SECONDS - 12)
            try:
                desktop.await_state('eds-event', lambda: desktop.guest('data', 'eds'), lambda row: False, timeout=30)
            finally:
                desktop.guest('data', 'service-restore', kind='calendar')
                desktop.guest('data', 'dav-stop')
        message = self.run_leg(journey)
        self.assertRegex(message, 'incomplete: LegBudgetExhausted: native Core leg budget of 2400 s exhausted '
                                  'after 240[01] s, before readiness eds-event; last operation: guest-data-eds')
        self.assertIn('0 of 4 applications completed, opened but not completed: ' + self.APP, message)
        self.assertEqual(self.actions[-6:], ['guest-data-service-restore', 'guest-data-dav-stop',
                         'guest-desktop-retire-frontends', 'guest-basic-cleanup', 'guest-web-stop-endpoint',
                         'guest-desktop-finish'])
        matrix = self.evidence['incomplete-core-apps-matrix']
        self.assertEqual((matrix['failure_type'], matrix['opened_apps']), ('LegBudgetExhausted', [self.APP]))
        self.assertEqual(self.evidence['core-apps-owned-fixture-retirement']['cleanup_errors'], [])

    def test_wait_never_swallows_the_exhausted_budget_and_keeps_what_it_saw(self):
        caught = []

        def journey(desktop):
            reads = []

            def read():
                reads.append(1)
                if len(reads) == 2:
                    # Past both this wait's own deadline and the leg's.
                    self.spend()
                    return desktop.guest('data', 'eds')
                return {'nodes': [{'role': 'frame', 'name': 'Contacts', 'showing': True}]}
            try:
                desktop.await_state('contacts', read, lambda row: False)
            except TimeoutError as error:
                caught.append(error)
                raise
        message = self.run_leg(journey)
        self.assertIsInstance(caught[0], core_apps.LegBudgetExhausted)
        self.assertIn('before guest-data-eds; last operation: readiness contacts', message)
        self.assertIn('last on screen: frame "Contacts"', message)

    def test_a_domain_that_rewords_or_catches_the_refusal_cannot_hide_it(self):
        def reworded(desktop):
            self.spend()
            try:
                desktop.guest('data', 'eds')
            except TimeoutError:
                raise RuntimeError('entry did not take focus')

        def caught(desktop):
            self.spend()
            for _ in range(2):
                with contextlib.suppress(TimeoutError):
                    desktop.guest('data', 'eds')
            self.complete(desktop)
        for journey in (reworded, caught):
            with self.subTest(journey.__name__):
                message = self.run_leg(journey)
                self.assertIn('leg budget of 2400 s exhausted', message)
                self.assertIn('before guest-data-eds; last operation: guest-desktop-prepare', message)
                self.assertNotIn('guest-data-eds', self.actions)
                self.assertNotIn('core-apps-component-results', self.evidence)

    def test_an_earlier_failure_keeps_its_own_cause(self):
        def journey(desktop):
            try:
                raise RuntimeError('chooser listed nothing')
            except RuntimeError:
                self.spend()
                with contextlib.suppress(TimeoutError):
                    desktop.guest('desktop', 'tree')
                raise
        self.assertIn('RuntimeError: chooser listed nothing', self.run_leg(journey))

    def test_only_restoring_requests_are_exempt(self):
        def request(operation, **arguments):
            return {'domain': 'desktop', 'operation': operation, 'arguments': arguments}
        for exempt in (request('display-scale', scale=1.0), request('audio-service', mode='restore'),
                       request('ime-engine', select=False), request('retire-frontends', actors=[])):
            self.assertTrue(core_apps._restores(exempt), exempt)
        for ordinary in (request('display-scale', scale=1.25), request('audio-service', mode='stop'),
                         request('ime-engine', select=True), request('tree'), {'action': 'lock'}):
            self.assertFalse(core_apps._restores(ordinary), ordinary)

    def test_job_log_gets_one_line_per_start_and_completion(self):
        def journey(desktop):
            desktop._dismiss_welcome = Mock(side_effect=InterruptedError)
            for app in (self.APP, self.APP, 'org.gnome.Loupe'):
                # A restart, and an application another leg owns, print nothing.
                with contextlib.suppress(InterruptedError):
                    desktop.start(app, 'label')
            self.spend(59)
            desktop._cuts, desktop._ime = {self.APP: {}}, {}
            actor = dict.fromkeys(('exe', 'exe_sha256', 'package', 'version', 'desktop_sha256',
                                   'code_entrypoints')) | {'id': self.APP}
            desktop._actors[self.APP] = actor
            desktop.close = lambda current: None
            desktop.result(actor, 'operation', {}, ime_applicability='x')
        self.run_leg(journey)
        printed = [line for line in self.printed.splitlines() if line.startswith('native Core: ')]
        self.assertEqual(printed, [f'native Core: {self.APP} started at 1 s',
                                   f'native Core: {self.APP} completed at 60 s'])

    def test_an_exhausted_leg_says_where_its_time_went(self):
        def journey(desktop):
            desktop._dismiss_welcome = Mock(side_effect=InterruptedError)
            desktop.guest('data', 'dav-start')
            with contextlib.suppress(InterruptedError):
                desktop.start(self.APP, 'label')
            for _ in range(3):
                desktop.guest('desktop', 'tree')
            self.spend(10)
            with contextlib.suppress(InterruptedError):
                desktop.start('org.gnome.Contacts', 'label')
            desktop.guest('data', 'eds')
            self.spend()
            desktop.guest('data', 'eds')
        self.run_leg(journey)
        profile = self.evidence['core-apps-time-profile']
        self.assertEqual(profile['applications'], [
            {'app': 'setup', 'seconds': 2, 'guest_calls': 2, 'guest_seconds': 2, 'kinds': [
                {'kind': 'guest-data-dav-start', 'calls': 1, 'seconds': 1},
                {'kind': 'guest-desktop-prepare', 'calls': 1, 'seconds': 1}]},
            {'app': self.APP, 'seconds': 13, 'guest_calls': 3, 'guest_seconds': 3, 'kinds': [
                {'kind': 'guest-desktop-tree', 'calls': 3, 'seconds': 3}]},
            {'app': 'org.gnome.Contacts', 'seconds': 1 + core_apps.LEG_BUDGET_SECONDS, 'guest_calls': 1,
             'guest_seconds': 1, 'kinds': [{'kind': 'guest-data-eds', 'calls': 1, 'seconds': 1}]}])
        self.assertIn(f'native Core time: {self.APP} 13 s, of which 3 s in 3 guest calls\n', self.printed)
        self.assertIn(f'native Core time: {self.APP} guest-desktop-tree: 3 calls, 3 s\n', self.printed)
        # Evidence keeps the files up to the incomplete matrix first.
        order = list(self.evidence)
        self.assertLess(order.index('core-apps-time-profile'), order.index('incomplete-core-apps-matrix'))

    def test_a_passing_leg_records_its_time_profile(self):
        self.assertIsNone(self.run_leg(self.complete))
        self.assertEqual([row['app'] for row in self.evidence['core-apps-time-profile']['applications']],
                         ['setup'])


class Receipt(unittest.TestCase):
    def test_receipt_binds_identity_and_exact_application_list(self):
        row = leg_receipt('system')
        self.assertTrue(row['passed'])
        self.assertEqual(row['domains'], ['system'])
        self.assertEqual(row['assigned_apps'], sorted(legs.LEGS['system']['apps']))
        self.assertEqual(row['completed_apps'], list(legs.LEGS['system']['apps']))
        self.assertEqual(row['automatic_timezone'], {'required': False, 'qualified': None})
        subject = row['identity']
        self.assertEqual((subject['commit'], subject['image_id'], subject['package_sha256']),
                         (COMMIT, IMAGE, PACKAGE))
        self.assertEqual(set(subject['installed_apps']), set(guest.APP_PACKAGES))
        self.assertEqual(subject['installed_apps']['org.gnome.Loupe'],
                         {'package': 'loupe', 'version': '51.0-1', 'desktop_sha256': '2' * 64})
        self.assertFalse(row['installed_signed_release_qualified'])

    def test_any_failed_lane_assertion_fails_the_leg(self):
        for assertions in ({legs.LEG_ASSERTION: False, 'V-PANEL': True},
                           {legs.LEG_ASSERTION: True, 'V-NOPANIC': False},
                           {'V-PANEL': True}, {}):
            with self.subTest(assertions=assertions):
                self.assertFalse(leg_receipt('basic', assertions=assertions)['passed'])

    def test_failed_boot_without_inventory_still_names_its_identity(self):
        row = legs.receipt('web', metadata(), None, [], None, {legs.LEG_ASSERTION: False})
        self.assertEqual((row['passed'], row['assigned_apps'], row['completed_apps']), (False, None, []))
        self.assertEqual(row['identity']['image_id'], IMAGE)
        self.assertIsNone(row['identity']['installed_apps'])


class Join(unittest.TestCase):
    def failed(self, rows, pattern, **changes):
        verdict = join(rows, **changes)
        self.assertFalse(verdict['passed'])
        self.assertTrue(any(re.search(pattern, error) for error in verdict['errors']), verdict['errors'])
        # No matrix or per-leg id is ever written as pass by a failed join.
        self.assertEqual(ledger_passes(verdict), set())
        self.assertTrue(all(line.split()[1] == 'fail' for line in legs.assertion_lines(verdict)))
        return verdict

    def test_complete_matrix_passes_and_writes_every_gate_id(self):
        verdict = join(all_receipts())
        self.assertEqual(verdict['errors'], [])
        self.assertTrue(verdict['passed'])
        self.assertEqual(verdict['apps'], sorted(guest.APP_PACKAGES))
        self.assertEqual(len(verdict['apps']), 28)
        self.assertEqual(verdict['identity']['image_id'], IMAGE)
        self.assertEqual(ledger_passes(verdict), MATRIX_IDS)
        self.assertFalse(verdict['installed_signed_release_qualified'])
        # Receipt order and a re-run leg's later attempt do not matter.
        rows = list(reversed(all_receipts()))
        rows[0]['run']['run_attempt'] = '2'
        self.assertTrue(join(rows)['passed'])
        # Podman prints the same image with or without its digest prefix.
        self.assertTrue(join(all_receipts(), image_id='b' * 64)['passed'])

    def test_missing_leg_fails(self):
        for absent in legs.LEGS:
            with self.subTest(absent=absent):
                rows = [row for row in all_receipts() if row['leg'] != absent]
                verdict = self.failed(rows, '^' + absent + ': receipt missing$')
                self.assertFalse(verdict['legs'][absent]['present'])
        self.failed([], 'basic: receipt missing')
        self.failed([], 'no installed application inventory')

    def test_failed_leg_fails(self):
        rows = all_receipts(media={'assertions': {legs.LEG_ASSERTION: False, 'V-PANEL': True}})
        verdict = self.failed(rows, '^media: V-CORE-APPS-LEG did not pass$')
        self.assertEqual([leg for leg, row in verdict['legs'].items() if not row['passed']], ['media'])
        rows = all_receipts(data={'assertions': {legs.LEG_ASSERTION: True, 'V-NOPANIC': False}})
        self.failed(rows, '^data: lane assertion V-NOPANIC did not pass$')
        rows = all_receipts()
        rows[0]['passed'] = False
        self.failed(rows, '^basic: leg did not pass$')
        rows = all_receipts(system={'completed': list(legs.LEGS['system']['apps'][:-1])})
        self.failed(rows, 'system: assigned application not completed: org.gnome.baobab')
        self.failed(rows, 'installed application completed by no leg: org.gnome.baobab')

    def test_duplicate_application_across_legs_fails(self):
        rows = all_receipts(data={'completed': [*legs.LEGS['data']['apps'], 'org.gnome.Loupe']})
        self.failed(rows, r'completed by more than one leg: org.gnome.Loupe \(basic, data\)')
        rows = all_receipts(basic={'completed': [*legs.LEGS['basic']['apps'], 'org.gnome.Loupe']})
        self.failed(rows, 'basic: application completed twice: org.gnome.Loupe')

    def test_extra_application_fails(self):
        rows = all_receipts(web={'completed': [*legs.LEGS['web']['apps'], 'org.gnome.Unknown']})
        self.failed(rows, 'not in the installed inventory: org.gnome.Unknown')
        self.failed(rows, 'web: completed application outside the assignment: org.gnome.Unknown')
        # Every leg agrees on an inventory holding an application no leg owns.
        installed = inventory(guest.APP_PACKAGES | {'org.gnome.Unknown': 'unknown'})
        rows = all_receipts(**{leg: {'installed': installed} for leg in legs.LEGS})
        self.failed(rows, 'installed application has no native Core leg: org.gnome.Unknown')
        installed = inventory({app: package for app, package in guest.APP_PACKAGES.items()
                               if app != 'org.gnome.Tour'})
        rows = all_receipts(**{leg: {'installed': installed} for leg in legs.LEGS})
        self.failed(rows, 'declared native Core application is not installed: org.gnome.Tour')

    def test_identity_mismatch_fails(self):
        for field, value in (('image_id', 'sha256:' + '9' * 64), ('commit', '9' * 40),
                             ('package_sha256', '9' * 64), ('base_image', 'other@sha256:' + '9' * 64),
                             ('member_sha256', {'/usr/bin/tuna-compositor': '9' * 64}),
                             ('built_tree', '9' * 40)):
            with self.subTest(field=field):
                rows = all_receipts(media={'source': metadata(**{field: value})})
                self.failed(rows, 'identity differs between legs basic and media: ' + field)
        changed = inventory()
        changed['apps']['org.gnome.Music']['version'] = '51.1-1'
        self.failed(all_receipts(media={'installed': changed}),
                    'identity differs between legs basic and media: installed_apps')
        changed = inventory()
        changed['installation']['after'] = {'glibc': '2.43'}
        self.failed(all_receipts(web={'installed': changed}),
                    'identity differs between legs basic and web: installation_sha256')
        changed = inventory()
        changed['observer_sha256'] = {'/usr/libexec/tuna-core-apps/guest.py': '9' * 64}
        self.failed(all_receipts(data={'installed': changed}),
                    'identity differs between legs basic and data: observer_sha256')

    def test_legs_must_run_on_what_this_run_admitted(self):
        self.failed(all_receipts(), 'different commit than this run admitted', commit='9' * 40)
        self.failed(all_receipts(), 'different image_id than this run admitted', image_id='sha256:' + '9' * 64)
        self.failed(all_receipts(), 'different package_sha256', package_sha256='9' * 64)
        # The image job failed or never ran: its outputs are empty.
        self.failed(all_receipts(), 'different image_id than this run admitted', image_id='')
        self.failed(all_receipts(), 'different package_sha256', package_sha256='')
        self.failed(all_receipts(media={'run_id': '4241'}), '^media: receipt belongs to another run$')
        self.failed(all_receipts(), 'receipt belongs to another run', run_id='')
        rows = all_receipts()
        rows[list(legs.LEGS).index('media')]['identity']['commit'] = None
        self.failed(rows, 'media: source, package, image or installed-inventory identity incomplete')

    def test_absent_skipped_cancelled_or_failed_jobs_fail(self):
        for result in ('failure', 'cancelled', 'skipped', ''):
            for job in ('core-apps-image', 'core-apps-leg'):
                with self.subTest(job=job, result=result):
                    jobs = {'core-apps-image': 'success', 'core-apps-leg': 'success'} | {job: result}
                    self.failed(all_receipts(), 'job ' + job + ' result is ' + (result or 'absent'), jobs=jobs)

    def test_malformed_repeated_and_undeclared_receipts_fail(self):
        self.failed([*all_receipts(), leg_receipt('basic')], 'more than one receipt for leg basic')
        self.failed([*all_receipts(), None], 'malformed leg receipt')
        self.failed([*all_receipts(), {'schema': 2, 'kind': legs.RECEIPT_KIND, 'leg': 'basic'}],
                    'malformed leg receipt')
        extra = leg_receipt('basic') | {'leg': 'everything'}
        self.failed([*all_receipts(), extra], 'receipt for an undeclared leg: everything')
        rows = all_receipts()
        rows[1]['installed_signed_release_qualified'] = True
        self.failed(rows, 'data: receipt claims signed-release qualification')
        rows = all_receipts()
        rows[1]['assigned_apps'] = rows[0]['assigned_apps']
        rows[1]['completed_apps'] = rows[0]['completed_apps']
        self.failed(rows, 'data: assignment differs from the partition of the installed inventory')

    def test_automatic_timezone_is_owed_by_exactly_its_leg(self):
        self.failed(all_receipts(web={'timezone': None}), 'web: automatic timezone not qualified by its leg')
        self.failed(all_receipts(web={'timezone': {'qualified': False}}),
                    'web: automatic timezone not qualified by its leg')
        self.failed(all_receipts(basic={'timezone': {'qualified': True}}),
                    'basic: automatic timezone claimed outside its leg')

    def test_failed_join_reports_each_leg_without_passing_it(self):
        verdict = join([row for row in all_receipts() if row['leg'] != 'web'])
        lines = {line.split()[0]: line for line in legs.assertion_lines(verdict)}
        self.assertEqual(set(lines), MATRIX_IDS)
        self.assertRegex(lines['V-CORE-APPS-BASIC'], r'^V-CORE-APPS-BASIC fail 5 applications: .*join failed')
        self.assertRegex(lines['V-CORE-APPS-WEB'], r'^V-CORE-APPS-WEB fail leg failed: receipt missing')
        self.assertRegex(lines['V-CORE-APPS-AUTOTZ'], r'^V-CORE-APPS-AUTOTZ fail leg web failed')
        self.assertRegex(lines['V-CORE-APPS'], r'^V-CORE-APPS fail join failed: web: receipt missing')


class JoinCommand(unittest.TestCase):
    def run_join(self, rows, *extra, image=IMAGE):
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            for index, row in enumerate(rows):
                directory = root / 'legs' / ('native-core-apps-receipt-%d' % index)
                directory.mkdir(parents=True)
                (directory / legs.RECEIPT_NAME).write_text(row if isinstance(row, str) else json.dumps(row))
            argv = ['join', '--receipts', str(root / 'legs'), '--out', str(root / 'out'),
                    '--commit', COMMIT, '--image-id', image, '--package-sha256', PACKAGE, '--run-id', RUN,
                    '--job', 'core-apps-image=success', *extra]
            with redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()):
                code = legs.main(argv)
            verdict = json.loads((root / 'out/join.json').read_text())
            return code, verdict, ledger.load_assertions([str(root / 'out/assertions.txt')])

    def test_command_writes_the_verdict_and_assertions_the_ledger_reads(self):
        code, verdict, passed = self.run_join(all_receipts(), '--job', 'core-apps-leg=success')
        self.assertEqual((code, verdict['passed'], passed), (0, True, MATRIX_IDS))

    def test_command_fails_closed(self):
        for rows, extra, image in (
                (all_receipts()[:-1], ['--job', 'core-apps-leg=success'], IMAGE),
                ([], ['--job', 'core-apps-leg=skipped'], IMAGE),
                (all_receipts(), ['--job', 'core-apps-leg=failure'], IMAGE),
                (all_receipts(), ['--job', 'core-apps-leg='], IMAGE),
                (all_receipts(), ['--job', 'core-apps-leg=success'], ''),
                ([*all_receipts()[:-1], '{truncated'], ['--job', 'core-apps-leg=success'], IMAGE)):
            with self.subTest(extra=extra, receipts=len(rows), image=image):
                code, verdict, passed = self.run_join(rows, *extra, image=image)
                self.assertEqual((code, verdict['passed'], passed), (1, False, set()))


class Evidence(unittest.TestCase):
    """The bounded diagnostic copy of a finished lane directory; it judges nothing."""
    MATRIX = '00004-incomplete-core-apps-matrix.json'

    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.lane, self.out = self.root / 'lane', self.root / 'evidence'

    def lane_file(self, name, content='{"completed_actual_app_results": []}', at=0):
        path = self.lane / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content)
        os.utime(path, (1000 + at, 1000 + at))
        return path

    def collect(self, **caps):
        timeline = legs.evidence(self.lane, self.out, **caps)
        self.assertEqual(json.loads((self.out / 'timeline.json').read_text()), timeline)
        return timeline

    def copied(self):
        return {str(path.relative_to(self.out)) for path in self.out.rglob('*')
                if path.is_file()} - {'timeline.json'}

    def core(self, *names):
        return {'core-apps/' + name for name in names}

    def test_timeline_orders_files_and_measures_gaps_and_labels(self):
        # Created out of order; a frame precedes the JSON that shares its number.
        self.lane_file('core-apps/00003-tree.json', 'x' * 30, at=10.5)
        self.lane_file('core-apps/00002-tree.json', 'x' * 20, at=4)
        self.lane_file('core-apps/00002-window.png', 'x' * 7, at=3)
        self.lane_file('core-apps/00001-app-result-org.gnome.Contacts.json', 'x' * 5, at=1)
        self.lane_file('core-apps/notes.txt', 'not numbered', at=2)
        timeline = self.collect()
        self.assertEqual(
            [(row['sequence'], row['label'], row['bytes'], row['mtime'], row['seconds_since_previous_file'])
             for row in timeline['files']],
            [(1, 'app-result-org.gnome.Contacts', 5, 1001, None), (2, 'window', 7, 1003, 2),
             (2, 'tree', 20, 1004, 1), (3, 'tree', 30, 1010.5, 6.5)])
        self.assertEqual(timeline['labels'], [
            {'label': 'tree', 'count': 2, 'seconds': 7.5, 'bytes': 50},
            {'label': 'window', 'count': 1, 'seconds': 2, 'bytes': 7},
            {'label': 'app-result-org.gnome.Contacts', 'count': 1, 'seconds': 0, 'bytes': 5}])
        self.assertIn('everything since the previous retained file', timeline['gap_meaning'])
        self.assertIn('no verdict', timeline['scope'])

    def test_matrix_copy_is_reduced_to_the_completed_application_ids(self):
        full = {'leg': 'data', 'completed_actual_app_results': [
                    {'app': {'app_id': 'org.gnome.Nautilus'}, 'trees': ['x' * 5000]},
                    {'app': {'app_id': 'org.gnome.Console'}, 'trees': ['x' * 5000]}],
                'not_qualified_apps': ['org.gnome.Contacts'], 'opened_apps': ['org.gnome.Contacts'],
                'failure_type': 'LegBudgetExhausted', 'failure_message': 'exhausted',
                'unconfirmed_guest_child': {'pending_guest_pid': 7}}
        original = self.lane_file('core-apps/' + self.MATRIX, json.dumps(full))
        timeline = self.collect()
        copy_path = self.out / 'core-apps' / self.MATRIX
        self.assertEqual(json.loads(copy_path.read_text()), full | {
            'completed_actual_app_results': ['org.gnome.Nautilus', 'org.gnome.Console']})
        self.assertLess(copy_path.stat().st_size, 1000)
        self.assertEqual(timeline['files'][0]['bytes'], original.stat().st_size)
        self.assertEqual(json.loads(original.read_text()), full)

    def test_selection_goes_back_from_the_matrix_and_cleanup_only_fills_room(self):
        self.lane_file('assertions.txt', 'V-CORE-APPS-LEG fail\n')
        self.lane_file(legs.RECEIPT_NAME)
        for name in ('00001-failed-early.json', '00002-tree.json', '00003-window.png', self.MATRIX,
                     '00005-cleanup-basic-cleanup.json', '00006-failed-late.json'):
            self.lane_file('core-apps/' + name)
        always = {'assertions.txt', legs.RECEIPT_NAME} | self.core(
            self.MATRIX, '00001-failed-early.json', '00006-failed-late.json')
        for files, more in ((6, ()), (7, ('00003-window.png',)), (8, ('00003-window.png', '00002-tree.json')),
                            (9, ('00003-window.png', '00002-tree.json', '00005-cleanup-basic-cleanup.json'))):
            with self.subTest(files=files):
                shutil.rmtree(self.out, ignore_errors=True)
                timeline = self.collect(max_files=files)
                self.assertEqual(self.copied(), always | self.core(*more))
                self.assertEqual(timeline['anchor'], {'file': self.MATRIX, 'kind': 'incomplete-matrix'})
                self.assertEqual({row['file'] for row in timeline['files'] if row['copied']},
                                 {Path(name).name for name in self.copied() if name.startswith('core-apps/')})
                self.assertEqual(len(timeline['files']), 6)

    def test_failures_are_copied_newest_first(self):
        for name in ('00001-failed-early.json', '00002-data-required-operation-incomplete.json',
                     '00003-failed-late.json', self.MATRIX):
            self.lane_file('core-apps/' + name)
        timeline = self.collect(max_files=4)
        self.assertEqual(self.copied(), self.core(
            self.MATRIX, '00003-failed-late.json', '00002-data-required-operation-incomplete.json'))
        self.assertEqual(timeline['omitted']['failed_files'], ['00001-failed-early.json'])

    def test_without_a_matrix_selection_goes_back_from_the_last_file(self):
        for number in range(1, 6):
            self.lane_file('core-apps/%05d-tree.json' % number)
        timeline = self.collect(max_files=3)
        self.assertEqual(self.copied(), self.core('00005-tree.json', '00004-tree.json'))
        self.assertEqual(timeline['anchor'], {'file': '00005-tree.json', 'kind': 'last-numbered-file'})

    def test_byte_cap_skips_an_oversized_file_and_continues(self):
        self.lane_file('core-apps/00001-tree.json', 'a' * 100)
        self.lane_file('core-apps/00002-failed-huge.json', 'b' * 50000)
        self.lane_file('core-apps/00003-tree.json', 'c' * 100)
        cap = 20000
        timeline = self.collect(max_bytes=cap)
        self.assertEqual(self.copied(), self.core('00001-tree.json', '00003-tree.json'))
        self.assertEqual(timeline['omitted'], {
            'files': 1, 'bytes': 50000, 'failed_files': ['00002-failed-huge.json']})
        self.assertEqual(timeline['caps'], {'files': legs.EVIDENCE_MAX_FILES, 'bytes': cap})

    def test_caps_cover_everything_written_and_all_legs_together(self):
        for number in range(1, 200):
            self.lane_file('core-apps/%05d-failed-tree.json' % number, 'x' * 997)
        for files, size in ((50, 10 ** 6), (800, 100000)):
            with self.subTest(files=files, size=size):
                shutil.rmtree(self.out, ignore_errors=True)
                timeline = self.collect(max_files=files, max_bytes=size)
                written = [path for path in self.out.rglob('*') if path.is_file()]
                self.assertLessEqual(len(written), files)
                self.assertLessEqual(sum(path.stat().st_size for path in written), size)
                self.assertGreater(len(written), 10)
                self.assertEqual(timeline['omitted']['files'], 199 - (len(written) - 1))
                self.assertEqual(len(timeline['omitted']['failed_files']), timeline['omitted']['files'])
        self.assertLessEqual(legs.EVIDENCE_MAX_FILES * len(legs.LEGS), 4800)
        self.assertLessEqual(legs.EVIDENCE_MAX_BYTES * len(legs.LEGS), 576 * 1024 * 1024)

    def test_symlinks_and_special_files_are_refused(self):
        secret = self.root / 'outside.json'
        secret.write_text('outside')
        self.lane_file('core-apps/00001-tree.json')
        (self.lane / 'core-apps/00002-tree.json').symlink_to(secret)
        os.mkfifo(self.lane / 'core-apps/00003-tree.json')
        (self.lane / 'assertions.txt').symlink_to(secret)
        timeline = self.collect()
        self.assertEqual(self.copied(), self.core('00001-tree.json'))
        self.assertEqual([row['file'] for row in timeline['files']], ['00001-tree.json'])
        for name in ('core-apps/00002-tree.json', 'core-apps/00003-tree.json', 'assertions.txt'):
            self.assertIn('refused, not a regular file: ' + name, timeline['problems'])

    def test_symlinked_evidence_directory_is_refused(self):
        real = self.root / 'real'
        real.mkdir()
        (real / '00001-tree.json').write_text('{}')
        self.lane.mkdir()
        (self.lane / 'core-apps').symlink_to(real)
        self.assertEqual(self.collect()['files'], [])
        self.assertEqual(self.copied(), set())

    def test_output_directory_must_be_new_or_empty(self):
        self.lane_file('core-apps/00001-tree.json')
        self.out.mkdir()
        self.collect()
        with self.assertRaisesRegex(ValueError, 'empty'):
            legs.evidence(self.lane, self.out)

    def test_missing_empty_and_malformed_lanes_say_so_and_exit_zero(self):
        def command():
            shutil.rmtree(self.out, ignore_errors=True)
            with redirect_stdout(io.StringIO()):
                self.assertEqual(legs.main(['evidence', '--lane', str(self.lane), '--out', str(self.out)]), 0)
            return json.loads((self.out / 'timeline.json').read_text())
        self.assertIn('lane directory missing', command()['problems'])
        self.lane.mkdir()
        self.assertIn('no numbered evidence in core-apps/', command()['problems'])
        self.lane_file('core-apps/00001-tree.json', '{truncated')
        for content in ('{truncated', '[]', '{"completed_actual_app_results": [{}]}', '[' * 200000):
            with self.subTest(content=content[:40]):
                self.lane_file('core-apps/' + self.MATRIX, content)
                timeline = command()
                self.assertTrue(any(problem.startswith('malformed JSON: core-apps/' + self.MATRIX)
                                    for problem in timeline['problems']), timeline['problems'])
                self.assertEqual(timeline['anchor']['file'], self.MATRIX)
                self.assertEqual(self.copied(), self.core('00001-tree.json'))
                self.assertEqual(timeline['omitted']['files'], 1)
        self.lane_file(legs.RECEIPT_NAME, '{truncated')
        self.assertTrue(any(problem.startswith('malformed JSON: ' + legs.RECEIPT_NAME)
                            for problem in command()['problems']))


class Workflow(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        import yaml
        cls.jobs = yaml.safe_load((ROOT / '.github/workflows/ci.yml').read_text())['jobs']

    @staticmethod
    def step(job, name):
        return next(step for step in job['steps'] if step.get('name') == name)

    def test_one_leg_job_per_declared_leg_inside_the_unchanged_job_limit(self):
        leg = self.jobs['core-apps-leg']
        self.assertEqual(leg['strategy']['matrix'], {'leg': list(legs.LEGS)})
        # fail fast on pull requests only (55c957aec); main and dispatch runs every leg
        self.assertEqual(leg['strategy']['fail-fast'], "${{ github.event_name == 'pull_request' }}")
        self.assertEqual(leg['timeout-minutes'], 60)
        # Only the lifecycle leg, with five boots and every installed gate, gets longer.
        self.assertEqual(self.jobs['marlin-vm']['timeout-minutes'],
                         "${{ matrix.profile == 'lifecycle' && 90 || 60 }}")
        run = self.step(leg, "Complete this leg's original native Core applications")
        self.assertEqual(run['env'], {'CORE_LEG': '${{ matrix.leg }}'})
        self.assertIn('--profile core-apps --core-leg "$CORE_LEG" --require-kvm --boots 1', run['run'])
        self.assertIn('--strip-image vm-lane-artifacts/strip-image.json', run['run'])

    def test_every_leg_boots_the_one_image_admitted_exactly_as_the_lifecycle_lane(self):
        image, leg, vm = (self.jobs[name] for name in ('core-apps-image', 'core-apps-leg', 'marlin-vm'))
        # The image is built once; a leg loads it and never builds or pulls.
        self.assertFalse(any('podman build' in step.get('run', '') or 'podman pull' in step.get('run', '')
                             for step in leg['steps']))
        load = self.step(leg, 'Load the one admitted image and require its exact identity')['run']
        self.assertIn('expected=$(cat /mnt/vm/core-image/image-id)', load)
        self.assertIn('test "$(scripts/tuna-vm-strip-image --canonical-image-id "$loaded")" = "$expected"', load)
        self.assertIn('cp /mnt/vm/core-image/base-digest /mnt/vm/base-digest', load)
        bind = 'Bind installed acceptance to the original package and immutable final image'
        install = 'Install the image to a raw disk with bootc'
        for job in (image, leg):
            self.assertEqual(self.step(job, bind)['run'], self.step(vm, bind)['run'])
            self.assertEqual(self.step(job, bind)['env'], {'IMAGE_FIXTURE': 'core-apps'})
        self.assertEqual(self.step(leg, install)['run'], self.step(vm, install)['run'])
        self.assertEqual(self.step(leg, 'Enable KVM')['run'], self.step(vm, 'Enable KVM')['run'])
        for name in ('Build the Marlin Tuna Desktop image and the VM test layer',
                     'Overlay the reference GDM 51 on the final fixture image',
                     'Inspect the actual final native image without rebuilding it'):
            self.assertEqual(self.step(image, name)['run'], self.step(vm, name)['run'])
        names = [step.get('name') for step in image['steps']]
        self.assertLess(names.index('Add the native Core application layer'),
                        names.index('Overlay the reference GDM 51 on the final fixture image'))
        self.assertEqual(image['outputs'], {'image_id': '${{ steps.image.outputs.image_id }}',
                                            'package_sha256': '${{ steps.image.outputs.package_sha256 }}'})
        # The ordinary lifecycle matrix no longer carries a Core member.
        for event in ('pull_request', 'push'):
            out = subprocess.run([str(ROOT / 'scripts/ci-select-lanes'), '--event', event, '--changed', '-'],
                                 input='scripts/lib/core_apps.py\n', text=True, capture_output=True,
                                 check=True, cwd=ROOT).stdout
            matrix = next(line for line in out.splitlines() if line.startswith('vm_matrix='))
            self.assertNotIn('core-apps', matrix)
        self.assertFalse(any('core-apps' in str(step.get('if', '')) for step in vm['steps']))

    def test_whole_consumer_is_selected_together(self):
        # Inside the marlin-vm lane, so a merge group (which never runs it)
        # skips the whole consumer by its lane gate.
        selected = ("contains(fromJSON(needs.select-lanes.outputs.lanes), 'marlin-vm') && "
                    "needs.select-lanes.outputs.core_apps == 'true'")
        # Each names its needs' results: the implicit success() would also
        # need the schedule gate above select-lanes (#2105).
        # Only a pull request asks the check jobs to have passed (#2055).
        checks = ['check', 'check-scripts', 'check-lint']
        checked = ("(github.event_name != 'pull_request' || (needs.check.result == 'success' && "
                   "needs.check-scripts.result == 'success' && needs.check-lint.result == 'success')) && ")
        for name, gate in (('core-apps-image', checked), ('core-apps-leg', '')):
            needs = self.jobs[name]['needs']
            self.assertEqual([need for need in needs if need in checks], checks if gate else [])
            passed = ''.join(f"needs.{need}.result == 'success' && " for need in needs if need not in checks) + gate
            self.assertEqual(self.jobs[name]['if'], '${{ !cancelled() && ' + passed + selected + ' }}')
        self.assertEqual(self.jobs['native-core-apps']['if'], '${{ always() && ' + selected + ' }}')
        self.assertEqual(self.jobs['select-lanes']['outputs']['core_apps'],
                         '${{ steps.lanes.outputs.core_apps }}')
        self.assertIn('core-apps-image', self.jobs['core-apps-leg']['needs'])

    def test_join_runs_after_any_leg_outcome_and_receives_every_result(self):
        job = self.jobs['native-core-apps']
        self.assertEqual(set(job['needs']), {'select-lanes', 'core-apps-image', 'core-apps-leg'})
        step = self.step(job, 'Join every leg into the complete native Core verdict')
        self.assertEqual(step['if'], 'always()')
        self.assertEqual(step['env'], {
            'IMAGE_ID': '${{ needs.core-apps-image.outputs.image_id }}',
            'PACKAGE_SHA256': '${{ needs.core-apps-image.outputs.package_sha256 }}',
            'IMAGE_RESULT': '${{ needs.core-apps-image.result }}',
            'LEGS_RESULT': '${{ needs.core-apps-leg.result }}'})
        for argument in ('core_apps_legs.py join', '--commit "$GITHUB_SHA"', '--image-id "$IMAGE_ID"',
                         '--package-sha256 "$PACKAGE_SHA256"', '--run-id "$GITHUB_RUN_ID"',
                         '--job "core-apps-image=$IMAGE_RESULT"', '--job "core-apps-leg=$LEGS_RESULT"'):
            self.assertIn(argument, step['run'])
        upload = job['steps'][-1]
        self.assertEqual((upload['if'], upload['with']['name']), ('always()', 'native-core-apps'))
        receipts = [step for step in self.jobs['core-apps-leg']['steps']
                    if step.get('with', {}).get('name') == 'native-core-apps-receipt-${{ matrix.leg }}']
        self.assertEqual([(step['if'], step['with']['path']) for step in receipts],
                         [('always()', 'vm-lane-artifacts/' + legs.RECEIPT_NAME)])
        download = next(step['with'] for step in job['steps'] if 'pattern' in step.get('with', {}))
        self.assertEqual(download['pattern'], 'native-core-apps-receipt-*')

    def test_bounded_evidence_is_uploaded_beside_the_unchanged_receipt_and_full_record(self):
        steps = self.jobs['core-apps-leg']['steps']
        collector = self.step(self.jobs['core-apps-leg'], 'Collect the bounded diagnostic evidence')
        # It judges nothing, so it cannot fail the leg.
        self.assertEqual((collector['if'], collector['continue-on-error']), ('always()', True))
        self.assertEqual(collector['run'], 'python3 scripts/lib/core_apps_legs.py evidence '
                                           '--lane vm-lane-artifacts --out native-core-apps-evidence')
        lane = next(index for index, step in enumerate(steps) if '--core-leg' in step.get('run', ''))
        self.assertGreater(steps.index(collector), lane)
        uploads = {step['with']['name']: step for step in steps
                   if step.get('uses', '').startswith('actions/upload-artifact@')}
        receipt, evidence, full = (uploads.pop('native-core-apps-' + name + '${{ matrix.leg }}')
                                   for name in ('receipt-', 'evidence-', ''))
        self.assertEqual(uploads, {})
        self.assertGreater(steps.index(evidence), steps.index(collector))
        for step, path in ((receipt, 'vm-lane-artifacts/' + legs.RECEIPT_NAME),
                           (evidence, 'native-core-apps-evidence/'), (full, 'vm-lane-artifacts/')):
            self.assertEqual((step['if'], step['with']['path']), ('always()', path))
            self.assertEqual((step['uses'], step['with']['retention-days']),
                             (receipt['uses'], receipt['with']['retention-days']))
        # The join downloads by pattern; no evidence artifact may match it.
        pattern = next(step['with']['pattern'] for step in self.jobs['native-core-apps']['steps']
                       if 'pattern' in step.get('with', {}))
        for leg in legs.LEGS:
            self.assertFalse(fnmatch.fnmatch('native-core-apps-evidence-' + leg, pattern))
            self.assertTrue(fnmatch.fnmatch('native-core-apps-receipt-' + leg, pattern))
        self.assertNotIn('evidence', self.step(
            self.jobs['native-core-apps'], 'Join every leg into the complete native Core verdict')['run'])

    def test_ledger_reads_only_the_join_and_requires_it_when_selected(self):
        job = self.jobs['parity-ledger']
        self.assertIn('native-core-apps', job['needs'])
        self.assertIn("needs.native-core-apps.result == (needs.select-lanes.outputs.core_apps == 'true' "
                      "&& 'success' || 'skipped')", job['if'])
        for producer in job['needs']:
            if producer != 'package-proofs':
                self.assertIn('needs.' + producer + '.result', job['if'])
        # package-proofs runs several lanes (#2144): the ledger waits on the
        # verdict of each one it cites, not on the job, which niri-parity,
        # a lane it does not cite, can fail.
        self.assertIn('package-proofs', job['needs'])
        self.assertEqual(set(re.findall(r"needs\.package-proofs\.([\w.-]+) == 'success'", job['if'])),
                         {'outputs.portal-security', 'outputs.remote-security', 'outputs.blur-parity',
                          'outputs.session-restore-gtk'})
        check = next(step['run'] for step in job['steps'] if 'tuna-ledger check' in step.get('run', ''))
        self.assertIn('core=(--assertions ledger-in/native-core-apps/assertions.txt)', check)
        self.assertNotIn('receipt', check)

    @unittest.skipUnless(shutil.which('jq'), 'the gate expression runs under jq')
    def test_gate_rejects_a_selected_consumer_whose_join_did_not_succeed(self):
        gate = self.jobs['ci-gate']
        # Runs after failed or skipped needs (only a superseded, cancelled
        # run skips it), so a failed join still fails the gate.
        self.assertEqual(gate['if'], '${{ !cancelled() }}')
        expression = re.search(r"jq -e '([^']+)'", gate['steps'][0]['run']).group(1)

        def passes(core, join_result, **others):
            needs = {name: {'result': 'success', 'outputs': {}} for name in gate['needs']}
            needs['select-lanes']['outputs'] = {'core_apps': core}
            needs['native-core-apps']['result'] = join_result
            for name, result in others.items():
                needs[name.replace('_', '-')]['result'] = result
            return subprocess.run(['jq', '-e', expression], input=json.dumps(needs), text=True,
                                  capture_output=True).returncode == 0
        self.assertTrue(passes('true', 'success'))
        self.assertTrue(passes('false', 'skipped', core_apps_image='skipped', core_apps_leg='skipped'))
        for result in ('skipped', 'failure', 'cancelled'):
            self.assertFalse(passes('true', result), result)
        self.assertFalse(passes('true', 'success', core_apps_leg='failure'))
        self.assertFalse(passes('true', 'success', core_apps_image='cancelled'))

    def test_sound_feedback_report_covers_every_report_only_gate(self):
        job = self.jobs['sound-feedback-report']
        self.assertEqual(job['name'], '${{ matrix.report }}-report (report-only)')
        self.assertIs(job['strategy']['fail-fast'], False)
        rows = job['strategy']['matrix']['include']
        # A promoted gate writes no result file: its row would report MISSING.
        self.assertEqual([row['gate'] for row in rows],
                         ['V-SETTINGS-BLUETOOTH'])
        self.assertEqual(rows, [{'report': gate.removeprefix('V-').lower(), 'gate': gate}
                                for gate in vm_shell_gates.REPORT_ONLY_GATES])
        step = self.step(job, 'Report gate result')
        self.assertEqual(step['env'], {'REPORT': '${{ matrix.report }}', 'GATE': '${{ matrix.gate }}'})
        self.assertNotIn('${{', step['run'])

    def test_ci_lanes_guide_names_the_sound_gates_dispatch_reports(self):
        guide = (ROOT / 'docs/testing/ci-lanes.md').read_text()
        section = guide[guide.index('To measure only the installed-VM sound gates'):
                        guide.index('`check` is three jobs side by side')]
        rows = self.jobs['sound-feedback-report']['strategy']['matrix']['include']
        self.assertEqual(re.findall(r'`([a-z-]+)-report`', section), [row['report'] for row in rows])
        for gate in vm_shell_gates.GATES:
            if gate.startswith('V-SETTINGS-'):
                self.assertIn(gate, section)

    def test_sound_feedback_report_names_its_artifact_after_the_verdict(self):
        job = self.jobs['sound-feedback-report']
        report = self.step(job, 'Report gate result')
        upload = job['steps'][-2]
        self.assertEqual(upload['uses'], 'actions/upload-artifact@v7.0.2')
        self.assertEqual(upload['with']['name'],
                         f"${{{{ matrix.report }}}}-${{{{ steps.{report['id']}.outputs.verdict || 'MISSING' }}}}")
        self.assertEqual(upload['with']['path'], 'report-out/')
        self.assertEqual(upload['with']['if-no-files-found'], 'ignore')
        # It runs whatever happened before it and cannot turn the job red.
        self.assertEqual(upload['if'], 'always()')
        self.assertIs(upload['continue-on-error'], True)
        self.assertEqual(job['permissions'], {'contents': 'read'})

    def test_sound_feedback_report_handles_pass_fail_and_invalid_results(self):
        job = self.jobs['sound-feedback-report']
        step = self.step(job, 'Report gate result')
        fetch = next(step for step in job['steps'] if 'download-artifact' in step.get('uses', ''))
        # marlin-vm can fail before it uploads. The action has no input to
        # tolerate a missing artifact and ignores unknown ones, so the step
        # itself must let the report run and name the missing result.
        self.assertIs(fetch.get('continue-on-error'), True)
        download = fetch['with']
        self.assertEqual(download, {'name': 'marlin-vm', 'path': 'report-artifact'})
        report, gate = 'settings-bluetooth', 'V-SETTINGS-BLUETOOTH'

        def run_step(root):
            summary = root / 'summary.md'
            summary.unlink(missing_ok=True)
            # Each case is a fresh job: no earlier output or upload directory.
            output = root / 'output.txt'
            output.unlink(missing_ok=True)
            shutil.rmtree(root / 'report-out', ignore_errors=True)
            ran = subprocess.run(['bash', '-euo', 'pipefail', '-c', step['run']], cwd=root,
                                 env={**os.environ, 'REPORT': report, 'GATE': gate,
                                      'GITHUB_STEP_SUMMARY': str(summary),
                                      'GITHUB_OUTPUT': str(output)},
                                 capture_output=True, text=True, timeout=30)
            uploaded = {path.name: path.read_text() for path in (root / 'report-out').glob('*')}
            return (ran, summary.read_text() if summary.exists() else '',
                    output.read_text() if output.exists() else '', uploaded)

        def assert_reported(ran, summary, output, uploaded, verdict, content=None, evidence=None):
            # Release tooling needs every job of the run green, so a FAIL
            # verdict is an annotation and a summary line, never a red job.
            self.assertEqual(ran.returncode, 0, ran.stdout + ran.stderr)
            line = f'{gate} (report-only): {verdict}'
            level = 'notice' if verdict.startswith('PASS') else 'warning'
            lines = ran.stdout.splitlines()
            self.assertTrue(any(out.startswith(line) for out in lines), ran.stdout)
            annotations = [out for out in lines if out.startswith('::')]
            self.assertEqual(len(annotations), 1, ran.stdout)
            self.assertTrue(annotations[0].startswith(f'::{level}::{line}'), ran.stdout)
            self.assertEqual(len(summary.splitlines()), 1, summary)
            self.assertTrue(summary.startswith(line), summary)
            # The artifact name carries one of three fixed words, never result text.
            word = 'MISSING' if content is None else verdict.split()[0]
            self.assertEqual(output, f'verdict={word}\n')
            files = {'verdict.txt': summary}
            if content is not None:
                files[f'{report}-result.json'] = content
            if evidence is not None:
                files[f'{report}.json'] = evidence
            self.assertEqual(uploaded, files)

        with tempfile.TemporaryDirectory() as tmp:
            # A failed download leaves no directory at all.
            assert_reported(*run_step(Path(tmp)), 'FAIL result file missing')

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            gates_dir = root / download['path'] / 'download/shell-gates'
            gates_dir.mkdir(parents=True)
            # Another gate's passing result must never stand in for this one's.
            (gates_dir / 'other-result.json').write_text('{"passed": true}')

            def run_report(content=None, evidence=None):
                for name, text in ((f'{report}-result.json', content), (f'{report}.json', evidence)):
                    (gates_dir / name).unlink(missing_ok=True)
                    if text is not None:
                        (gates_dir / name).write_text(text)
                return run_step(root)

            cases = (
                (json.dumps({'passed': True, 'detail': 'it worked'}), 'PASS it worked'),
                (json.dumps({'passed': False, 'detail': 'it broke'}), 'FAIL it broke'),
                # A detail must not start a workflow command of its own.
                (json.dumps({'passed': False, 'detail': 'it broke\n::error::x'}), 'FAIL it broke ::error::x'),
                (json.dumps({'passed': False, 'detail': 'lone \ud800'}), 'FAIL lone ?'),
                ('{not json', 'FAIL could not read result:'),
                ('[]', 'FAIL could not read result:'),
                (None, 'FAIL result file missing'),
            )
            for content, verdict in cases:
                # Evidence is only printed: absent or malformed, the verdict stands.
                for evidence in (None, '{"peak": 4242}', '{broken evidence'):
                    with self.subTest(content=content, evidence=evidence):
                        ran, *published = run_report(content, evidence)
                        assert_reported(ran, *published, verdict, content, evidence)
                        self.assertFalse(any(out.startswith('::error::') for out in ran.stdout.splitlines()))
                        if evidence is not None:
                            self.assertIn(evidence, ran.stdout)

    def test_only_a_sound_gates_only_dispatch_fails_a_report_that_did_not_pass(self):
        job = self.jobs['sound-feedback-report']
        step = job['steps'][-1]
        self.assertEqual(step['name'], 'Fail a sound-only measurement with its reason')
        self.assertEqual(step['env'], {'REPORT': '${{ matrix.report }}', 'GATE': '${{ matrix.gate }}'})
        self.assertNotIn('${{', step['run'])
        # `inputs` is empty on push, schedule and pull requests, and the input
        # is false on an ordinary dispatch. An empty verdict is a missing one.
        self.assertEqual(step['if'], "${{ !cancelled() && inputs.sound_gates_only && "
                                     "steps.report.outputs.verdict != 'PASS' }}")
        self.assertEqual([other.get('name') for other in job['steps'] if 'exit 1' in other.get('run', '')],
                         [step['name']])

    def test_a_failed_sound_only_measurement_ends_with_its_reason(self):
        step = self.jobs['sound-feedback-report']['steps'][-1]
        report, gate = 'settings-bluetooth', 'V-SETTINGS-BLUETOOTH'

        def run_step(files):
            with tempfile.TemporaryDirectory() as tmp:
                for name, text in files.items():
                    path = Path(tmp, 'report-out', name)
                    path.parent.mkdir(exist_ok=True)
                    path.write_text(text)
                ran = subprocess.run(['bash', '-eo', 'pipefail', '-c', step['run']], cwd=tmp,
                                     env={**os.environ, 'REPORT': report, 'GATE': gate},
                                     capture_output=True, text=True, timeout=30)
            self.assertEqual(ran.returncode, 1, ran.stdout + ran.stderr)
            lines = ran.stdout.splitlines()
            # Everything but the last line is printed with commands stopped.
            stop = re.fullmatch(r'::stop-commands::([0-9a-f]{32})', lines[0])
            self.assertTrue(stop, lines[0])
            self.assertEqual(lines[-2], f'::{stop[1]}::')
            return stop[1], lines[1:-2], lines[-1]

        verdict = f'{gate} (report-only): FAIL no queue on the server'
        token, body, last = run_step({
            'verdict.txt': verdict + '\n',
            # Neither file ends in a newline: the resume line stays its own.
            f'{report}-result.json': '{"passed": false,\n::error::injected\n"detail": "no queue on the server"}',
            f'{report}.json': 'EARLY' + 'x' * 20000 + 'LATE'})
        self.assertEqual((body[0], last), (verdict, verdict))
        text = '\n'.join(body)
        self.assertLess(text.index('::error::injected'), text.index('LATE'))
        self.assertNotIn('EARLY', text)
        self.assertLess(len(text), 8192 + 1000)
        # A new token every time, so evidence cannot know it.
        other, body, last = run_step({'verdict.txt': f'{gate} (report-only): FAIL result file missing\n'})
        self.assertNotEqual(token, other)
        self.assertEqual(last, f'{gate} (report-only): FAIL result file missing')
        # The report step itself died: still a named reason.
        self.assertEqual(run_step({})[2], f'{gate} (report-only): MISSING no verdict was written')

    def test_accounts_portal_activation_cannot_hold_the_arch_package_step_open(self):
        # A portal left behind by activation inherits the caller's stdout: read
        # through a pipe, it hung arch-package and so skipped marlin-vm (#1734).
        run, = (step['run'] for step in self.jobs['arch-package']['steps']
                if '--dest org.tunaos.portal.Accounts' in step.get('run', ''))
        script = '\n'.join(line for line in run.replace('\\\n', ' ').splitlines()
                           if not line.lstrip().startswith('#'))
        call, = (line.strip() for line in script.splitlines() if 'dbus-run-session' in line)
        # The whole line: bounded, not captured, and both streams sent to
        # files. "[^|`]" leaves no room for a pipe before the final "||".
        self.assertRegex(call, r'^timeout --kill-after=\d+ \d+ dbus-run-session -- gdbus introspect '
                               r'[^|`]*>"\$[\w/]+" 2>(?:"\$[\w/]+"|&1)(?: \|\|.*)?$')
        self.assertRegex(script, r'for method in GetIdentity ResolveCollaborators SignIn; do\n'
                                 r'(?:(?!\ndone\b)[\s\S])*\$method\((?:(?!\ndone\b)[\s\S])*exit 1\n')


if __name__ == '__main__':
    unittest.main()
