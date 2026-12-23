#!/usr/bin/python3
"""Turn Orca on and off from stock GNOME 51 Settings (V-STOCK-SCREEN-READER).

Usage: tuna-stock-screen-reader-proof.py initial|restarted (run by
tests/portal-reference/screen-reader-run.sh; see stock-screen-reader.md
beside it).

`initial` turns the Seeing page's Screen Reader switch on, `restarted` finds
Orca back in the next session and turns the switch off. Every change is a real
key event to a Settings widget found by its accessible name;
`screen-reader-enabled` is only ever read here, by a separate process.
"""
import hashlib
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import time

import pyatspi
from gi.repository import Gio, GLib

OUT = Path('/out')
STATE = OUT / 'compositor-state.json'
SPOKEN = OUT / 'spoken.log'
READER = OUT / 'initial-reader.json'
SPEECH = Path(__file__).with_name('tuna-orca-speech.py')
BUS = Gio.bus_get_sync(Gio.BusType.SESSION, None)
NAME = 'org.gnome.Settings'
EXE = Path('/usr/bin/gnome-control-center')
SHELL = Path('/candidate/usr/bin/tuna-shell-gtk')
COMPOSITOR = Path('/candidate/usr/bin/tuna-compositor')
ORCA_NAME = 'org.gnome.Orca1.Service'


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
    raise RuntimeError(f'{label}; {reader_state()}')


def save(name, value):
    (OUT / f'{PHASE}-{name}.json').write_text(json.dumps(value, indent=2))


def snapshot(case):
    subprocess.run(['scrot', '-o', str(OUT / f'{PHASE}-{case}.png')], check=True, timeout=10)
    save(f'{case}-state', scene())


def scene():
    return json.loads(STATE.read_text())


def reader_state():
    state = scene()
    return {'enabled': enabled(), 'state': state['screen_reader_state'], 'pid': state['screen_reader_pid'],
            'keyboard': (state['a11y_keyboard'] or {}).get('owner')}


def enabled():
    # A fresh independent process reads the shared backend, without a setter.
    value = subprocess.check_output(['gsettings', 'get', 'org.gnome.desktop.a11y.applications',
                                     'screen-reader-enabled'], text=True, timeout=10).strip()
    if value not in ('true', 'false'):
        raise RuntimeError(f'unexpected screen-reader-enabled value {value}')
    return value == 'true'


def process(pid):
    fields = Path(f'/proc/{pid}/stat').read_text().rsplit(')', 1)[1].split()
    return {'pid': pid, 'state': fields[0], 'parent': int(fields[1]), 'start_ticks': fields[19],
            'uid': Path(f'/proc/{pid}').stat().st_uid}


def program(pid, executable):
    """The identity of one process that runs exactly this program file."""
    actual = Path(f'/proc/{pid}/exe').resolve(strict=True)
    if actual != executable.resolve(strict=True):
        raise RuntimeError(f'process {pid} runs {actual}, not {executable}')
    record = process(pid)
    del record['state']
    return {**record, 'executable': str(actual), 'sha256': hashlib.sha256(actual.read_bytes()).hexdigest()}


def owner_pid(name):
    return bus_call('GetConnectionUnixProcessID', '(s)', (name,))


def orcas():
    """Every running Orca in the container, whoever started it."""
    found = []
    for path in Path('/proc').glob('[0-9]*'):
        try:
            words = (path / 'cmdline').read_bytes().replace(b'\0', b' ').split()
        except OSError:  # it exited meanwhile
            continue
        if any(os.path.basename(word) == b'orca' for word in words[:3]):
            found.append(int(path.name))
    return found


def active_reader(label):
    """The compositor's own live Orca, once it is active with its keyboard."""
    def active():
        state = scene()
        pid = state['screen_reader_pid']
        keyboard = (state['a11y_keyboard'] or {}).get('owner')
        return state['screen_reader_state'] == 'active' and pid and keyboard and (pid, keyboard)
    pid, keyboard = wait_for(active, f'{label}: no active Orca owning the KeyboardMonitor', 90)
    reader = process(pid)
    if reader['state'] == 'Z' or reader['parent'] != HOST['pid'] or reader['uid'] != os.getuid():
        raise RuntimeError(f"{label}: Orca is not a live child of the compositor {HOST['pid']}: {reader}")
    if owner_pid(ORCA_NAME) != pid or owner_pid(keyboard) != pid:
        raise RuntimeError(f'{label}: {ORCA_NAME} or the KeyboardMonitor belongs to another process than {pid}')
    if not enabled():
        raise RuntimeError(f'{label}: Orca runs without screen-reader-enabled')
    del reader['state']
    save(f'{label}-reader', reader)
    return reader


def no_reader(label):
    """The preference is off, and neither the compositor nor /proc has an Orca."""
    def none():
        state = scene()
        return (not enabled() and state['screen_reader_state'] == 'disabled'
                and state['screen_reader_pid'] is None and not orcas()
                and not bus_call('NameHasOwner', '(s)', (ORCA_NAME,)))
    wait_for(none, f'{label}: the screen reader is not off')


def key(name):
    """One real key press and release in the compositor's own X11 window."""
    hosts = subprocess.check_output(['xdotool', 'search', '--onlyvisible', '--name', '^Smithay'],
                                    text=True, timeout=5).split()
    if len(hosts) != 1:
        raise RuntimeError('expected exactly one actual Smithay keyboard host')
    pid = int(subprocess.check_output(['xdotool', 'getwindowpid', hosts[0]], text=True, timeout=5))
    if pid != HOST['pid']:
        raise RuntimeError('the keyboard host is not the candidate compositor')
    subprocess.run(['xdotool', 'windowfocus', '--sync', hosts[0]], check=True, timeout=5)
    subprocess.run(['xdotool', 'key', '--clearmodifiers', name], check=True, timeout=5)
    time.sleep(.2)


def speaks(reader):
    """This Orca reads its learn mode. Insert+H is asked again when missed:
    the compositor reports Orca active before it listens."""
    def said(step, keys, line, seconds):
        with SPOKEN.open('a') as log:
            log.write(f'=== {PHASE}-{step}\n')
        key(keys)
        result = subprocess.run([sys.executable, str(SPEECH), 'expect', str(SPOKEN), f'{PHASE}-{step}',
                                 str(seconds), line], capture_output=True, text=True)
        print(step, result.stdout, result.stderr, flush=True)
        return result.returncode == 0
    for attempt in range(1, 9):
        if said(f'learn-{attempt}', 'Insert+h', 'Entering learn mode.', 8):
            break
        # Back to where the try began.
        key('Escape')
        time.sleep(1)
    else:
        raise RuntimeError(f'Orca never spoke its learn mode; {reader_state()}')
    if not said('learn-exit', 'Escape', 'Exiting learn mode.', 30):
        raise RuntimeError(f'Orca did not say that it left learn mode; {reader_state()}')
    if active_reader('spoken') != reader:
        raise RuntimeError('another Orca took over while it spoke')


class Settings:
    """One run of the installed Accessibility panel, on its Seeing page."""

    def __init__(self, case):
        self.case = case

    def __enter__(self):
        metadata = EXE.stat()
        if metadata.st_uid != 0 or metadata.st_mode & 0o022 or not stat.S_ISREG(metadata.st_mode):
            raise RuntimeError(f'{self.case}: Settings is not the installed root-owned program')
        self.log = (OUT / f'{PHASE}-{self.case}-settings.log').open('w')
        self.process = subprocess.Popen([str(EXE), 'universal-access'], stdout=self.log, stderr=self.log)
        try:
            wait_for(lambda: bus_call('NameHasOwner', '(s)', (NAME,)), f'{self.case}: Settings did not start', 30)
            self.identity = program(self.process.pid, EXE)
            if self.identity['uid'] != 1000:
                raise RuntimeError(f'{self.case}: Settings does not run as the ordinary user')
            save(f'{self.case}-settings-identity', self.identity)
            wait_for(lambda: scene().get('focused_app_id') == NAME, f'{self.case}: Settings has no compositor focus')
            self.press('Seeing')
            wait_for(lambda: self.find('Screen Reader') is not None, f'{self.case}: the Seeing page did not open')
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
        try:
            snapshot(f'{self.case}-failure')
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
        """A bounded walk of this Settings process: one record per accessible."""
        self.guard()
        records = []

        def walk(node, ancestors):
            depth = len(ancestors)
            if depth > 48 or len(records) >= 4096:
                raise RuntimeError('Settings accessible tree exceeded its bound')
            node.clear_cache()
            state = node.getState()
            control = (node.name or '', node.getRoleName())
            # A switch row and the switch inside it are both named switches.
            records.append({'name': control[0], 'role': control[1], 'depth': depth,
                            'inner': control in ancestors,
                            'showing': state.contains(pyatspi.STATE_SHOWING),
                            'focused': state.contains(pyatspi.STATE_FOCUSED),
                            'checked': state.contains(pyatspi.STATE_CHECKED)})
            for index in range(node.childCount):
                child = node.getChildAtIndex(index)
                if child is not None:
                    walk(child, [*ancestors, control])
        desktop = pyatspi.Registry.getDesktop(0)
        for index in range(desktop.childCount):
            app = desktop.getChildAtIndex(index)
            if app is not None and app.get_process_id() == self.process.pid:
                walk(app, [])
        save(f'{self.case}-settings-a11y', records)
        return records

    def find(self, name):
        """The one showing control of this name, or None."""
        found = [record for record in self.tree()
                 if record['showing'] and not record['inner']
                 and record['name'] == name and record['role'] == CONTROLS[name]]
        if len(found) > 1:
            raise RuntimeError(f'{self.case}: {len(found)} showing controls are named {name}')
        return found[0] if found else None

    def press(self, name):
        """Reach the control with genuine Tabs only, then press Return, which
        activates a list row (Space there starts Settings' search)."""
        for _ in range(60):
            control = self.find(name)
            if control is not None and control['focused']:
                key('Return')
                return
            key('Tab')
        raise RuntimeError(f'{self.case}: Tab never focused {name}')

    def turn(self, on):
        """Flip the Screen Reader switch; Settings itself writes the preference."""
        self.press('Screen Reader')
        wait_for(lambda: enabled() == on, f'{self.case}: the switch did not write screen-reader-enabled')

    def shows(self, on):
        """The page's own switch agrees with the preference."""
        def agrees():
            switch = self.find('Screen Reader')
            return switch is not None and switch['checked'] == on
        wait_for(agrees, f"{self.case}: the Screen Reader switch does not show {'on' if on else 'off'}")


def initial():
    no_reader('start')
    snapshot('start')
    with Settings('on') as settings:
        # Opening the page changes nothing by itself.
        settings.shows(False)
        no_reader('opened')
        settings.turn(True)
        reader = active_reader('on')
        settings.shows(True)
        snapshot('on')
        settings.guard()
    speaks(reader)
    READER.write_text(json.dumps(reader))


def restarted():
    first = json.loads(READER.read_text())
    if not enabled():
        raise RuntimeError('screen-reader-enabled did not survive the restart')
    reader = active_reader('restarted')
    if (reader['pid'], reader['start_ticks']) == (first['pid'], first['start_ticks']):
        raise RuntimeError(f'the same Orca survived the restart: {reader}')
    if orcas() != [reader['pid']]:
        raise RuntimeError(f'other Orcas run beside {reader}: {orcas()}')
    speaks(reader)
    with Settings('off') as settings:
        settings.shows(True)
        if active_reader('reopened') != reader:
            raise RuntimeError('opening Settings replaced Orca')
        snapshot('reopened')
        settings.turn(False)
        no_reader('off')
        settings.shows(False)
        snapshot('off')
        settings.guard()


# The accessible roles of the 51.0 panel's controls, by name.
CONTROLS = {'Seeing': 'button', 'Screen Reader': 'switch'}
PHASE = sys.argv[1]
PHASES = {'initial': initial, 'restarted': restarted}
if PHASE not in PHASES:
    raise SystemExit(f'unknown phase {PHASE}')
wait_for(lambda: bus_call('NameHasOwner', '(s)', ('org.gnome.Shell',)), 'the GTK shell did not start', 30)
SESSION = program(owner_pid('org.gnome.Shell'), SHELL)
HOST = program(SESSION['parent'], COMPOSITOR)
save('session', {'shell': SESSION, 'compositor': HOST})
PHASES[PHASE]()
