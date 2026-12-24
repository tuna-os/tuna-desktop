#!/usr/bin/python3
"""Custom shortcuts through stock GNOME 51 Settings (V-STOCK-CUSTOM-SHORTCUTS).

Usage: tuna-stock-custom-shortcuts-proof.py initial|restarted GSD_PID (run by
tests/portal-reference/custom-shortcuts-run.sh; see stock-custom-shortcuts.md
beside it).

`initial` adds a shortcut in the Keyboard panel, edits its chord and gives the
chord to a second one; `restarted` finds that one back in the next session and
removes both. Every change is a real key event to a Settings widget found by
its accessible name and role; the settings are only ever read here, by a
separate process. GSD_PID is the gsd-media-keys that must run the commands.
"""
import ast
import hashlib
import importlib.util
import json
from pathlib import Path
import stat
import subprocess
import sys
import time

import pyatspi
from gi.repository import Gio, GLib

OUT = Path('/out')
STATE = OUT / 'compositor-state.json'
RUNS = OUT / 'ran.txt'
GRABS = OUT / 'bus.jsonl'
BUS = Gio.bus_get_sync(Gio.BusType.SESSION, None)
NAME = 'org.gnome.Settings'
EXE = Path('/usr/bin/gnome-control-center')
GSD = Path('/usr/libexec/gsd-media-keys')
GSD_NAME = 'org.gnome.SettingsDaemon.MediaKeys'
SHELL = Path('/candidate/usr/bin/tuna-shell-gtk')
COMPOSITOR = Path('/candidate/usr/bin/tuna-compositor')
SCHEMA = 'org.gnome.settings-daemon.plugins.media-keys'
CONSENT_LAYER = 'tuna-shortcut-consent'
# The two shortcuts, their commands (which append their own name to RUNS), and
# the chords: as xdotool presses them, as Settings shows and as it saves them.
FIRST, SECOND = 'Proof One', 'Proof Two'
COMMANDS = {FIRST: 'probe-one', SECOND: 'probe-two'}
OLD, NEW = 'ctrl+alt+y', 'ctrl+alt+u'
SHOWN = {OLD: 'Ctrl+Alt+Y', NEW: 'Ctrl+Alt+U'}
SAVED = {OLD: '<Control><Alt>y', NEW: '<Control><Alt>u'}
CONFLICT = ('This key combination is already being used for “%s”. '
            'This shortcut will be disabled.')

spec = importlib.util.spec_from_file_location(
    'gsd_media_keys_bus', Path(__file__).with_name('gsd-media-keys-bus.py'))
media_keys_bus = importlib.util.module_from_spec(spec)
spec.loader.exec_module(media_keys_bus)


def bus_call(method, signature, args):
    return BUS.call_sync('org.freedesktop.DBus', '/org/freedesktop/DBus',
                         'org.freedesktop.DBus', method,
                         GLib.Variant(signature, args), None,
                         Gio.DBusCallFlags.NONE, 5000, None).unpack()[0]


def wait_for(predicate, label, seconds=15):
    """The predicate's first true value."""
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        while GLib.MainContext.default().pending():
            GLib.MainContext.default().iteration(False)
        try:
            value = predicate()
        except GLib.GError as error:  # an accessible or a bus name went away
            value = None
            print(f'{label}: {error}', flush=True)
        if value:
            return value
        time.sleep(.1)
    raise RuntimeError(label)


def save(name, value):
    (OUT / f'{PHASE}-{name}.json').write_text(json.dumps(value, indent=2))


def snapshot(case):
    subprocess.run(['scrot', '-o', str(OUT / f'{PHASE}-{case}.png')], check=True, timeout=10)
    save(f'{case}-state', scene())


def scene():
    return json.loads(STATE.read_text())


def program(pid, executable):
    """The identity of one process that runs exactly this program file."""
    actual = Path(f'/proc/{pid}/exe').resolve(strict=True)
    if actual != executable.resolve(strict=True):
        raise RuntimeError(f'process {pid} runs {actual}, not {executable}')
    fields = Path(f'/proc/{pid}/stat').read_text().rsplit(')', 1)[1].split()
    return {'pid': pid, 'parent': int(fields[1]), 'start_ticks': fields[19],
            'uid': Path(f'/proc/{pid}').stat().st_uid, 'executable': str(actual),
            'sha256': hashlib.sha256(actual.read_bytes()).hexdigest()}


def owner_pid(name):
    return bus_call('GetConnectionUnixProcessID', '(s)', (name,))


def setting(schema, key):
    # A fresh independent process reads the shared backend, without a setter.
    value = subprocess.check_output(['gsettings', 'get', schema, key], text=True, timeout=10)
    return ast.literal_eval(value.strip().removeprefix('@as '))


def shortcuts():
    """The saved custom shortcuts: {name: (path, command, binding)}."""
    found = {}
    for path in setting(SCHEMA, 'custom-keybindings'):
        name, command, binding = (setting(f'{SCHEMA}.custom-keybinding:{path}', key)
                                  for key in ('name', 'command', 'binding'))
        found[name] = (path, command, binding)
    return found


def saved(expected, label):
    """Wait until exactly these shortcuts ({name: chord or None}) are saved."""
    def agrees():
        return {name: row[1:] for name, row in shortcuts().items()} == {
            name: (f'/out/bin/{COMMANDS[name]}', SAVED[chord] if chord else '')
            for name, chord in expected.items()}
    try:
        wait_for(agrees, label)
    finally:
        save('shortcuts', shortcuts())


def grab(chord):
    """The action of gsd-media-keys' live grab of this chord, or None."""
    return media_keys_bus.live_grabs(media_keys_bus.load_rows(GRABS), GSD_OWNER).get(SAVED[chord])


def held(chord, label, before=None):
    """Wait until gsd holds the chord by another grab than `before`."""
    wait_for(lambda: grab(chord) not in (None, before), f'{label}: gsd-media-keys never grabbed {chord}')
    # The compositor gets a grab after the shell has answered it.
    time.sleep(1)


def released(chord, label):
    wait_for(lambda: grab(chord) is None, f'{label}: gsd-media-keys kept its grab of {chord}')
    time.sleep(1)


def host_window():
    hosts = subprocess.check_output(['xdotool', 'search', '--onlyvisible', '--name', '^Smithay'],
                                    text=True, timeout=5).split()
    if len(hosts) != 1:
        raise RuntimeError('expected exactly one actual Smithay keyboard host')
    pid = int(subprocess.check_output(['xdotool', 'getwindowpid', hosts[0]], text=True, timeout=5))
    if pid != HOST['pid']:
        raise RuntimeError('the keyboard host is not the candidate compositor')
    return hosts[0]


def keyboard(*command):
    """Real key events in the compositor's own X11 window."""
    subprocess.run(['xdotool', 'windowfocus', '--sync', host_window()], check=True, timeout=5)
    subprocess.run(['xdotool', *command], check=True, timeout=15)
    time.sleep(.2)


def key(name):
    keyboard('key', '--clearmodifiers', name)


def runs():
    return RUNS.read_text().split()


def chord_runs(chord, shortcut, label):
    """One press of the chord runs exactly this shortcut's command, or none."""
    before = runs()
    expected = before + ([COMMANDS[shortcut]] if shortcut else [])
    key(chord)
    if shortcut:
        wait_for(lambda: len(runs()) > len(before), f'{label}: {chord} ran nothing, not {shortcut}')
    # A second or a wrong command would have run by now.
    time.sleep(1.5)
    if runs() != expected:
        raise RuntimeError(f'{label}: {chord} ran {runs()[len(before):]}, not {expected[len(before):]}')
    print(f'{label}: {chord} ran {expected[len(before):]}', flush=True)


class Settings:
    """One run of the installed Keyboard panel, on its Custom Shortcuts page."""

    def __init__(self, case, empty=False):
        self.case = case
        self.empty = empty

    def __enter__(self):
        metadata = EXE.stat()
        if metadata.st_uid != 0 or metadata.st_mode & 0o022 or not stat.S_ISREG(metadata.st_mode):
            raise RuntimeError(f'{self.case}: Settings is not the installed root-owned program')
        self.log = (OUT / f'{PHASE}-{self.case}-settings.log').open('w')
        self.process = subprocess.Popen([str(EXE), 'keyboard'], stdout=self.log, stderr=self.log)
        try:
            wait_for(lambda: bus_call('NameHasOwner', '(s)', (NAME,)), f'{self.case}: Settings did not start', 30)
            self.identity = program(self.process.pid, EXE)
            if self.identity['uid'] != 1000:
                raise RuntimeError(f'{self.case}: Settings does not run as the ordinary user')
            save(f'{self.case}-settings-identity', self.identity)
            wait_for(lambda: scene().get('focused_app_id') == NAME, f'{self.case}: Settings has no compositor focus')
            self.press('View and Customize Shortcuts')
            self.press('Custom Shortcuts')
            self.wait_control('Add Shortcut…' if self.empty else 'Add Shortcut')
        except BaseException:
            self.failed()
            raise
        return self

    def __exit__(self, kind, error, trace):
        if kind is not None:
            self.failed()
            return
        self.stop()
        wait_for(lambda: not bus_call('NameHasOwner', '(s)', (NAME,)), f'{self.case}: Settings did not exit')
        wait_for(lambda: not scene()['windows'], f'{self.case}: the desktop still has windows')

    def failed(self):
        """Keep what is on screen, and the accessible tree, for the artifact."""
        try:
            snapshot(f'{self.case}-failure')
            self.tree()
        except Exception as error:  # the first failure is the one to report
            print(f'{self.case}: no complete failure evidence: {error}', flush=True)
        finally:
            self.stop()

    def stop(self):
        self.process.terminate()
        try:
            self.process.wait(timeout=10)
        finally:
            self.log.close()

    def guard(self):
        if (self.process.poll() is not None or program(self.process.pid, EXE) != self.identity
                or owner_pid(NAME) != self.process.pid):
            raise RuntimeError(f'{self.case}: the original Settings process changed')

    def tree(self):
        """A bounded walk of this Settings process: one record per accessible.
        GTK leaves out hidden widgets and the hidden pages of a stack."""
        self.guard()
        records = []

        def walk(node, ancestors):
            if len(ancestors) > 48 or len(records) >= 4096:
                raise RuntimeError('Settings accessible tree exceeded its bound')
            node.clear_cache()
            state = node.getState()
            own = len(records)
            records.append({'name': node.name or '', 'role': node.getRoleName(), 'ancestors': ancestors,
                            'showing': state.contains(pyatspi.STATE_SHOWING),
                            'focused': state.contains(pyatspi.STATE_FOCUSED)})
            for index in range(node.childCount):
                child = node.getChildAtIndex(index)
                if child is not None:
                    walk(child, [*ancestors, own])
        desktop = pyatspi.Registry.getDesktop(0)
        for index in range(desktop.childCount):
            app = desktop.getChildAtIndex(index)
            if app is not None and app.get_process_id() == self.process.pid:
                walk(app, [])
        save(f'{self.case}-settings-a11y', records)
        return records

    def find(self, name, records=None):
        """The index and record of the one showing control of this name and its
        role, or None."""
        found = [(index, record) for index, record in enumerate(records or self.tree())
                 if record['showing'] and record['name'] == name and record['role'] == CONTROLS[name]]
        if len(found) > 1:
            raise RuntimeError(f'{self.case}: {len(found)} showing controls are named {name}')
        return found[0] if found else None

    def wait_control(self, name, present=True):
        wait_for(lambda: (self.find(name) is not None) == present,
                 f"{self.case}: {name} is {'not there' if present else 'still there'}")

    def label(self, text, control=None):
        """Whether a label of this text shows (inside the named control)."""
        records = self.tree()
        inside = self.find(control, records) if control else None
        if control and inside is None:
            return False
        return any(record['showing'] and record['role'] == 'label' and record['name'] == text
                   and (inside is None or inside[0] in record['ancestors']) for record in records)

    def focus(self, name):
        """Reach the control with genuine keys only. Tab enters a list of
        shortcuts at one row and then leaves it: its rows take the arrows."""
        for _ in range(80):
            records = self.tree()
            control = self.find(name, records)
            if control is not None and control[1]['focused']:
                return
            step = 'Tab'
            if control is not None and control[1]['role'] in ROWS:
                for index, record in enumerate(records):
                    if (record['focused'] and record['role'] in ROWS
                            and record['ancestors'] == control[1]['ancestors']):
                        step = 'Down' if index < control[0] else 'Up'
            key(step)
        raise RuntimeError(f'{self.case}: no key ever focused {name}')

    def press(self, name):
        """Return activates a row or a button (Space on a row starts a search)."""
        self.focus(name)
        key('Return')

    def fill(self, name, text):
        self.focus(name)
        keyboard('type', '--delay', '30', text)

    def capture(self, chord, prompt):
        """Settings itself reads the chord. It asks the compositor to inhibit
        the desktop's shortcuts first, which GNOME grants it unasked."""
        self.press('Shortcut')
        wait_for(lambda: self.label(prompt), f'{self.case}: Settings does not ask for a chord')
        time.sleep(1)
        if any(layer.get('namespace') == CONSENT_LAYER for layer in scene()['layers']):
            raise RuntimeError(f'{self.case}: the shell asked whether Settings may inhibit shortcuts')
        before = runs()
        key(chord)
        wait_for(lambda: self.label(SHOWN[chord], 'Shortcut'), f'{self.case}: Settings did not capture {chord}')
        time.sleep(1)
        if runs() != before:
            raise RuntimeError(f'{self.case}: {chord} ran a command while Settings captured it')

    def add(self, name, chord, button, holder=None):
        """The Add Shortcut dialog, with the shortcut that already has the chord."""
        self.press(button)
        self.fill('Name', name)
        self.fill('Command', f'/out/bin/{COMMANDS[name]}')
        self.capture(chord, 'Enter the new shortcut')
        if holder:
            wait_for(lambda: self.label(CONFLICT % holder), f'{self.case}: no conflict with {holder} is shown')
            snapshot(f'{self.case}-conflict')
        elif self.label(CONFLICT % FIRST):
            raise RuntimeError(f'{self.case}: a free chord is shown as taken')
        self.press('Add')
        self.wait_control('Command', present=False)
        self.lists(name, chord)

    def edit(self, name, chord):
        self.press(name)
        self.wait_control('Remove')
        self.capture(chord, f'Enter new keyboard shortcut for “{name}”')
        self.press('Done')
        self.wait_control('Command', present=False)
        self.lists(name, chord)

    def remove(self, name):
        self.press(name)
        self.press('Remove')
        self.wait_control('Command', present=False)
        self.wait_control(name, present=False)

    def lists(self, name, chord):
        """The page's row of this shortcut shows this chord, or none."""
        text = SHOWN[chord] if chord else 'Disabled'
        wait_for(lambda: self.label(text, name), f'{self.case}: the row of {name} does not show {text}')

    def offers_no_reset(self, name):
        """Tab from a row goes to its Reset button where 51.0 offers one; it
        never does for a custom shortcut."""
        self.focus(name)
        key('Tab')
        focused = [record['name'] for record in self.tree() if record['focused']]
        if 'Reset Shortcut' in focused:
            raise RuntimeError(f'{self.case}: Settings offers Reset for {name}; exercise it here')


def initial():
    saved({}, 'start: there are custom shortcuts already')
    snapshot('start')
    chord_runs(OLD, None, 'before Add')
    with Settings('add', empty=True) as settings:
        settings.add(FIRST, OLD, 'Add Shortcut…')
        saved({FIRST: OLD}, 'Add did not save the shortcut')
        snapshot('added')
        settings.guard()
    held(OLD, 'after Add')
    chord_runs(OLD, FIRST, 'after Add')

    # Settings keeps the focus here, so these presses also show that it gave
    # the desktop its shortcuts back.
    with Settings('change') as settings:
        settings.edit(FIRST, NEW)
        saved({FIRST: NEW}, 'Edit did not save the chord')
        released(OLD, 'after Edit')
        held(NEW, 'after Edit')
        chord_runs(OLD, None, 'the chord Edit replaced')
        chord_runs(NEW, FIRST, 'the chord Edit set')
        snapshot('edited')

        first_grab = grab(NEW)
        settings.add(SECOND, NEW, 'Add Shortcut', holder=FIRST)
        saved({FIRST: None, SECOND: NEW}, 'the conflicting Add did not move the chord')
        settings.lists(FIRST, None)
        held(NEW, 'after the conflict', before=first_grab)
        chord_runs(NEW, SECOND, 'after the conflict')
        snapshot('replaced')
        settings.guard()


def restarted():
    saved({FIRST: None, SECOND: NEW}, 'the shortcuts did not survive the restart')
    held(NEW, 'after the restart')
    chord_runs(NEW, SECOND, 'after the restart')
    with Settings('remove') as settings:
        settings.lists(FIRST, None)
        settings.lists(SECOND, NEW)
        snapshot('reopened')
        settings.offers_no_reset(SECOND)
        settings.remove(SECOND)
        saved({FIRST: None}, 'Remove kept the shortcut')
        released(NEW, 'after Remove')
        chord_runs(NEW, None, 'after Remove')
        settings.remove(FIRST)
        saved({}, 'Remove kept the last shortcut')
        settings.wait_control('Add Shortcut…')
        snapshot('removed')
        settings.guard()


# The accessible roles of the 51.0 panel's controls, by name: a row with an
# arrow is a button, any other one a list item.
ROWS = ('button', 'list item')
CONTROLS = {'View and Customize Shortcuts': 'button', 'Custom Shortcuts': 'button',
            'Add Shortcut…': 'button', 'Add Shortcut': 'button',
            'Name': 'text', 'Command': 'text', 'Shortcut': 'list item',
            'Add': 'button', 'Done': 'button', 'Remove': 'button',
            FIRST: 'list item', SECOND: 'list item'}
PHASE = sys.argv[1]
PHASES = {'initial': initial, 'restarted': restarted}
if PHASE not in PHASES:
    raise SystemExit(f'unknown phase {PHASE}')
wait_for(lambda: bus_call('NameHasOwner', '(s)', ('org.gnome.Shell',)), 'the GTK shell did not start', 30)
SESSION = program(owner_pid('org.gnome.Shell'), SHELL)
HOST = program(SESSION['parent'], COMPOSITOR)
wait_for(lambda: bus_call('NameHasOwner', '(s)', (GSD_NAME,)), f'gsd-media-keys never owned {GSD_NAME}', 30)
MEDIA_KEYS = program(int(sys.argv[2]), GSD)
if owner_pid(GSD_NAME) != MEDIA_KEYS['pid']:
    raise RuntimeError(f'{GSD_NAME} belongs to another process than gsd-media-keys {MEDIA_KEYS["pid"]}')
GSD_OWNER = bus_call('GetNameOwner', '(s)', (GSD_NAME,))
save('session', {'shell': SESSION, 'compositor': HOST, 'gsd-media-keys': MEDIA_KEYS})
PHASES[PHASE]()
