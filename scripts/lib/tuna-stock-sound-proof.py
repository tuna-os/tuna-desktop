#!/usr/bin/python3
"""Drive stock GNOME 51 Settings' Sound panel against a private PipeWire.

Usage: tuna-stock-sound-proof.py initial|restarted|surround (run by
tests/portal-reference/sound-run.sh; see stock-sound.md beside it).

Every change under test is a real key event to a Settings widget found by
its accessible name, or to the shell's own volume slider. PipeWire's own
tools only read the result back, remove the selected output for the
unavailable-device case, and add the six-channel one of the surround case. The
alert chooser's sound theme and `theme-name` are only ever read here: Settings
writes them. Alert sounds are asked for as applications do: a GTK client's bell
and a notification with a sound name.
"""
import functools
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

import tuna_stock_sound as sound

OUT = Path('/out')
STATE = OUT / 'compositor-state.json'
WIREPLUMBER_STATE = OUT / 'state/wireplumber'
BUS = Gio.bus_get_sync(Gio.BusType.SESSION, None)
NAME = 'org.gnome.Settings'
EXE = Path('/usr/bin/gnome-control-center')
SHELL = Path('/candidate/usr/bin/tuna-shell-gtk')
COMPOSITOR = Path('/candidate/usr/bin/tuna-compositor')
FIRST_SINK, SECOND_SINK = 'tuna-sound-first-sink', 'tuna-sound-second-sink'
FIRST_SOURCE, SECOND_SOURCE = 'tuna-sound-first-source', 'tuna-sound-second-source'
NODES = (FIRST_SINK, SECOND_SINK, FIRST_SOURCE, SECOND_SOURCE)
LABELS = {FIRST_SINK: 'Tuna First Speakers', SECOND_SINK: 'Tuna Second Speakers',
          FIRST_SOURCE: 'Tuna First Microphone', SECOND_SOURCE: 'Tuna Second Microphone'}
# Two applications playing in the first session only.
FIRST_APP, SECOND_APP = 'tuna-sound-first-app', 'tuna-sound-second-app'
APPS = {FIRST_APP: 'Tuna First Player', SECOND_APP: 'Tuna Second Player'}
EVERY = (*NODES, *APPS)
# The six-channel output, which only the surround phase adds, at the end of the
# second session.
SURROUND_SINK, SURROUND_LABEL = 'tuna-sound-surround-sink', 'Tuna Surround Speakers'
FRONT, REAR, LFE = ('FL', 'FR', 'FC'), ('RL', 'RR'), 'LFE'
SURROUND_LEVEL = 60
# Off centre towards the rear, which lowers the front channels only.
FADE = -.3
SUBWOOFER_LEVEL = 40
# PulseAudio's 16-bit cubic volumes round what Settings writes.
ROUNDING = 1e-3
# PA_VOLUME_NORM: what Settings' volume sliders call 100%.
PULSE_NORM = 65536
BALANCE = .3
APP_LEVEL = 40
SHELL_STEPS = 10
# Where the shell slider goes after zero: clear of the first sink's level.
SHELL_RAISED = 50
# The Volume Levels row of every event sound, and the level it is moved to.
SYSTEM_SOUNDS = 'System Sounds'
ALERT_LEVEL = 75
# The alert chooser's options, as its radio buttons are named, and the file
# in ALERTS_DIR that Settings links for each.
ALERTS = {'None': None, 'Click': 'click', 'String': 'string', 'Swing': 'swing', 'Hum': 'hum'}
ALERTS_DIR = Path('/usr/share/sounds/gnome/default/alerts')
CUSTOM_THEME = '__custom'
# What Settings itself sets when the chooser first opens, and the choice.
FIRST_ALERT, CHOSEN_ALERT = 'Click', 'Hum'
SOUNDS = OUT / 'data/sounds'
# Written by the canberra-gtk-play wrapper of sound-run.sh.
CALLS = OUT / 'canberra-calls'
# A Wayland client without a window: the display's beep is xdg-system-bell.
BELL_CLIENT = """
import gi
gi.require_version('Gtk', '4.0')
from gi.repository import Gdk, Gtk
if not Gtk.init_check():
    raise SystemExit('no display')
display = Gdk.Display.get_default()
if display.__gtype__.name != 'GdkWaylandDisplay':
    raise SystemExit(f'not a Wayland client: {display}')
display.beep()
display.sync()
"""


def bus_call(method, signature, args):
    return BUS.call_sync('org.freedesktop.DBus', '/org/freedesktop/DBus',
                         'org.freedesktop.DBus', method,
                         GLib.Variant(signature, args), None,
                         Gio.DBusCallFlags.NONE, 5000, None).unpack()[0]


def drain():
    while GLib.MainContext.default().pending():
        GLib.MainContext.default().iteration(False)


def wait_for(predicate, label, seconds=15):
    """The predicate's first true value; the failure carries its last one."""
    end = time.monotonic() + seconds
    value = None
    while time.monotonic() < end:
        drain()
        try:
            value = predicate()
        except GLib.GError as error:  # an accessible died while being read
            value = None
            print(f'{label}: {error}', flush=True)
        if value:
            return value
        time.sleep(.1)
    raise RuntimeError(label)


def save(name, value):
    (OUT / f'{PHASE}-{name}.json').write_text(json.dumps(value, indent=2))


def screenshot(case):
    subprocess.run(['scrot', '-o', str(OUT / f'{PHASE}-{case}.png')], check=True, timeout=10)


def scene():
    return json.loads(STATE.read_text())


@functools.lru_cache
def digest(path, *_file):
    """The hash of one program file, read again only when the file changes."""
    return hashlib.sha256(path.read_bytes()).hexdigest()


def process_identity(pid, executable):
    actual = Path(f'/proc/{pid}/exe').resolve(strict=True)
    if actual != executable.resolve(strict=True):
        raise RuntimeError(f'process {pid} runs {actual}, not {executable}')
    file = actual.stat()
    fields = Path(f'/proc/{pid}/stat').read_text().rsplit(')', 1)[1].split()
    return {'pid': pid, 'parent': int(fields[1]), 'start_ticks': fields[19], 'executable': str(actual),
            'sha256': digest(actual, file.st_dev, file.st_ino, file.st_size, file.st_mtime_ns)}


def bus_identity(name, executable):
    owner = bus_call('GetNameOwner', '(s)', (name,))
    pid = bus_call('GetConnectionUnixProcessID', '(s)', (owner,))
    uid = bus_call('GetConnectionUnixUser', '(s)', (owner,))
    if uid != os.getuid() or uid != 1000:
        raise RuntimeError(f'{name} does not belong to the ordinary user')
    return {'owner': owner, 'uid': uid, **process_identity(pid, executable)}


def graph():
    return json.loads(subprocess.check_output(['pw-dump'], timeout=10))


def reading(names=EVERY):
    return sound.summary(graph(), names)


def tree(pid, label):
    """A bounded walk of one process: its accessibles and their records."""
    nodes, records = [], []

    def walk(node, depth, ancestors):
        if depth > 48 or len(nodes) >= 4096:
            raise RuntimeError('bounded accessible tree exceeded')
        node.clear_cache()
        state = node.getState()
        record = {'name': node.name or '', 'role': node.getRoleName(), 'depth': depth,
                  'showing': state.contains(pyatspi.STATE_SHOWING),
                  'focused': state.contains(pyatspi.STATE_FOCUSED),
                  'checked': state.contains(pyatspi.STATE_CHECKED),
                  'ancestors': ancestors}
        if record['role'] == 'slider':
            record['value'] = node.queryValue().currentValue
        index = len(nodes)
        nodes.append(node)
        records.append(record)
        for child_index in range(node.childCount):
            child = node.getChildAtIndex(child_index)
            if child is not None:
                walk(child, depth + 1, ancestors + [index])

    desktop = pyatspi.Registry.getDesktop(0)
    for index in range(desktop.childCount):
        app = desktop.getChildAtIndex(index)
        if app is not None and app.get_process_id() == pid:
            walk(app, 0, [])
    save(f'{label}-a11y', records)
    return nodes, records


def only(records, role, name):
    """The index of the one showing accessible with this role and name."""
    found = [index for index, record in enumerate(records)
             if record['showing'] and record['role'] == role and record['name'] == name]
    if len(found) > 1:
        raise RuntimeError(f'{len(found)} showing accessibles are the {role} {name}')
    return found[0] if found else None


def labels_under(records, index):
    return [record['name'] for record in records
            if index in record['ancestors'] and record['showing'] and record['role'] == 'label']


def host_window():
    """The compositor's own X11 window, focused: where real input goes."""
    hosts = subprocess.check_output(['xdotool', 'search', '--onlyvisible', '--name', '^Smithay'],
                                    text=True, timeout=5).split()
    if len(hosts) != 1:
        raise RuntimeError('expected exactly one actual Smithay keyboard host')
    pid = int(subprocess.check_output(['xdotool', 'getwindowpid', hosts[0]], text=True, timeout=5))
    if process_identity(pid, COMPOSITOR) != HOST:
        raise RuntimeError('keyboard host identity changed from the original candidate compositor')
    subprocess.run(['xdotool', 'windowfocus', '--sync', hosts[0]], check=True, timeout=5)
    return hosts[0]


def key(name):
    """One real key press and release."""
    host_window()
    subprocess.run(['xdotool', 'key', name], check=True, timeout=5)
    drain()
    time.sleep(.2)


def click(node):
    """One real click in the middle of a top bar control."""
    # The bar starts at the output's origin, so window coordinates are the output's.
    box = node.queryComponent().getExtents(pyatspi.WINDOW_COORDS)
    subprocess.run(['xdotool', 'mousemove', '--window', host_window(), str(box.x + box.width // 2),
                    str(box.y + box.height // 2), 'click', '1'], check=True, timeout=5)


def shell_slider(case):
    """The quick-settings volume slider's level, from the shell's own tree."""
    pressed = None

    def opened():
        nonlocal pressed
        nodes, records = tree(SESSION['pid'], f'{case}-shell')
        slider = only(records, 'slider', 'Volume')
        if slider is not None:
            return records[slider]
        # The button toggles: give one press time to map the menu.
        if pressed is None or time.monotonic() - pressed > 5:
            button = only(records, 'button', 'System')
            if button is not None:
                click(nodes[button])
                pressed = time.monotonic()
        return None
    return wait_for(opened, f'{case}: the shell shows no quick-settings volume slider')['value']


def shell_follows(case, name):
    """Wait until the shell's slider shows `name`'s level, then close it."""
    seen = {}

    def level():
        volumes = sound.channel_volumes(graph(), name)
        seen.update(expected=sound.slider_percent(volumes), slider=shell_slider(case))
        return abs(seen['expected'] - seen['slider']) <= 1
    try:
        wait_for(level, f'{case}: the shell slider does not show the level of {name}')
    except RuntimeError as error:
        raise RuntimeError(f'{error}: {seen}') from error
    finally:
        save(f'{case}-shell-slider', seen)
        screenshot(f'{case}-shell')
    key('Escape')
    wait_for(lambda: only(tree(SESSION['pid'], f'{case}-shell-closed')[1], 'slider', 'Volume') is None,
             f'{case}: quick settings did not close')


def move_shell_slider(case, target):
    """Move the shell's focused Volume slider with real arrow keys, 1% at a
    time, and leave quick settings open."""
    start = shell_slider(case)

    def shown():
        _, records = tree(SESSION['pid'], f'{case}-shell')
        index = only(records, 'slider', 'Volume')
        return None if index is None else records[index]

    def slider():
        return wait_for(shown, f'{case}: quick settings closed under the keys', 5)
    for _ in range(60):
        if slider()['focused']:
            break
        key('Tab')
    else:
        raise RuntimeError(f"{case}: Tab never focused the shell's Volume slider")
    for _ in range(120):
        value = slider()['value']
        # Zero is reached only exactly: the slider mutes there.
        if value <= (target + .5 if target else 0) if target < start else value >= target - .5:
            return
        key('Left' if target < start else 'Right')
    raise RuntimeError(f"{case}: arrow keys never moved the shell's Volume slider to {target}")


class Settings:
    """One run of the installed Sound panel."""

    def __init__(self, case):
        self.case = case

    def __enter__(self):
        metadata = EXE.stat()
        if metadata.st_uid != 0 or metadata.st_mode & 0o022 or not stat.S_ISREG(metadata.st_mode):
            raise RuntimeError(f'{self.case}: Settings is not the installed root-owned program')
        self.log = (OUT / f'{PHASE}-{self.case}-settings.log').open('w')
        self.process = subprocess.Popen([str(EXE), 'sound'], stdout=self.log, stderr=self.log)
        try:
            wait_for(lambda: bus_call('NameHasOwner', '(s)', (NAME,)), f'{self.case}: Settings did not start', 30)
            self.identity = bus_identity(NAME, EXE)
            if self.identity['pid'] != self.process.pid:
                raise RuntimeError(f'{self.case}: another process owns {NAME}')
            save(f'{self.case}-settings-identity', self.identity)
            self.focused()
            wait_for(lambda: self.selected('Output Device') and self.selected('Input Device'),
                     f'{self.case}: the Sound panel shows no devices', 30)
        except BaseException:
            self.explain()
            self.stop()
            raise
        return self

    def __exit__(self, kind, error, trace):
        if kind is not None:
            self.explain()
            screenshot(f'{self.case}-failure')
        self.stop()
        if kind is None:
            wait_for(lambda: not bus_call('NameHasOwner', '(s)', (NAME,)), f'{self.case}: Settings did not exit')
            wait_for(lambda: not scene()['windows'], f'{self.case}: the desktop still has windows')

    def stop(self):
        self.process.terminate()
        try:
            self.process.wait(timeout=10)
        finally:
            self.log.close()

    def explain(self):
        """Print what the panel shows when a surround step fails (#2365)."""
        if PHASE != 'surround':
            return

        @functools.lru_cache
        def records():
            # Without guard(): a changed process is no reason to say nothing.
            return tree(self.process.pid, f'{self.case}-failure')[1]
        for line in sound.failure_report({
                'Output Device': lambda: labels_under(records(), only(records(), 'combo box', 'Output Device')),
                'sliders': lambda: sound.sliders(records())}):
            print(f'{self.case}: {line}', flush=True)

    def guard(self):
        if self.process.poll() is not None or bus_identity(NAME, EXE) != self.identity:
            raise RuntimeError(f'{self.case}: the original Settings process changed')
        if bus_identity('org.gnome.Shell', SHELL) != SESSION:
            raise RuntimeError(f'{self.case}: the original shell process changed')

    def focused(self):
        wait_for(lambda: scene().get('focused_app_id') == NAME, f'{self.case}: Settings has no compositor focus')

    def tree(self):
        self.guard()
        return tree(self.identity['pid'], f'{self.case}-settings')

    def selected(self, row):
        """The device a closed device row names."""
        _, records = self.tree()
        combo = only(records, 'combo box', row)
        if combo is None:
            return None
        names = [name for name in labels_under(records, combo) if name in LABELS.values()]
        return names[0] if len(names) == 1 else None

    def focus(self, role, name, find=only):
        """Reach the control `find` picks with genuine Tabs only."""
        self.focused()
        for _ in range(60):
            nodes, records = self.tree()
            index = find(records, role, name)
            if index is not None and records[index]['focused']:
                return
            key('Tab')
        raise RuntimeError(f'{self.case}: Tab never focused the {role} {name}')

    def choose(self, row, name):
        """Open a device row, walk to the device's item and press Return."""
        label = LABELS[name]
        self.focus('combo box', row)
        key('Return')

        def current():
            _, records = self.tree()
            for index, record in enumerate(records):
                if record['focused'] and record['role'] == 'list item':
                    names = [text for text in labels_under(records, index) if text in LABELS.values()]
                    if len(names) == 1:
                        return names[0]
            return None
        first = wait_for(current, f'{self.case}: the {row} list did not open')
        if first == label:
            raise RuntimeError(f'{self.case}: {label} was already selected')
        screenshot(f'{self.case}-list')
        for direction in ('Down', 'Down', 'Down', 'Up', 'Up', 'Up'):
            if current() == label:
                break
            key(direction)
        if wait_for(current, f'{self.case}: the {row} list lost its focus') != label:
            raise RuntimeError(f'{self.case}: arrow keys never reached {label}')
        key('Return')
        wait_for(lambda: self.selected(row) == label, f'{self.case}: {row} does not show {label}')

    def slider(self, name, find=only, unit=1):
        """The value of the slider `find` picks, in `unit`s, or None."""
        _, records = self.tree()
        index = find(records, 'slider', name)
        return None if index is None else records[index]['value'] / unit

    def move_slider(self, name, target, within=.011, find=only, unit=1):
        """Arrow keys on one focused slider, one step at a time."""
        self.focus('slider', name, find)
        for _ in range(60):
            value = self.slider(name, find, unit)
            if value is None:
                raise RuntimeError(f'{self.case}: the {name} slider is missing')
            if abs(value - target) < within:
                return
            key('Right' if value < target else 'Left')
        raise RuntimeError(f'{self.case}: arrow keys never moved {name} to {target}: it was last at {value}')

    def open_levels(self, rows=(SYSTEM_SOUNDS, *APPS.values())):
        """Open the Volume Levels page: System Sounds and every playing application."""
        self.focus('button', 'Volume Levels')
        key('Return')
        for row in rows:
            wait_for(lambda row=row: self.level(row) is not None,
                     f'{self.case}: Volume Levels has no slider for {row}')

    def level(self, row):
        """One row's slider, in percent of its full level."""
        return self.slider(row, row_slider, PULSE_NORM / 100)

    def move_level(self, row, target):
        """Arrow keys on one row's focused slider, 1% at a time."""
        self.move_slider(row, target, .6, row_slider, PULSE_NORM / 100)

    def open_alerts(self):
        """Open the Alert Sound page, which lists every alert."""
        self.focus('button', 'Alert Sound')
        key('Return')
        wait_for(lambda: sound.options(self.tree()[1], ALERTS).keys() == ALERTS.keys(),
                 f'{self.case}: Alert Sound does not list {list(ALERTS)}')

    def shows_alert(self, name):
        """Open the Alert Sound page and see `name` selected."""
        self.open_alerts()
        wait_for(lambda: sound.checked_option(self.tree()[1], ALERTS) == name,
                 f'{self.case}: Alert Sound does not show {name} selected')

    def choose_alert(self, name):
        """Tab into the open page's list, walk to an alert and press Return."""
        self.focused()

        def current():
            return sound.focused_option(self.tree()[1], ALERTS)
        for _ in range(60):
            if current() is not None:
                break
            key('Tab')
        else:
            raise RuntimeError(f'{self.case}: Tab never reached the alerts')
        for direction in ('Down',) * len(ALERTS) + ('Up',) * len(ALERTS):
            if current() == name:
                break
            key(direction)
        if wait_for(current, f'{self.case}: the alerts lost the focus') != name:
            raise RuntimeError(f'{self.case}: arrow keys never reached {name}')
        key('Return')
        wait_for(lambda: sound.checked_option(self.tree()[1], ALERTS) == name,
                 f'{self.case}: Alert Sound does not show {name} selected')


def row_slider(records, role, label):
    return sound.row_control(records, label, role)


def playing(case):
    """Both applications still play, so their volumes are of live streams."""
    now = graph()
    states = {name: sound.node_state(now, name) for name in APPS}
    if set(states.values()) != {'running'}:
        raise RuntimeError(f'{case}: the applications are not playing: {states}')


def reaches(case, expected, label, read=reading):
    """Wait for a PipeWire reading that `expected` accepts, and keep it."""
    seen = {}

    def accepted():
        seen.update(read())
        return expected(seen)
    try:
        wait_for(accepted, f'{case}: {label}')
    except RuntimeError as error:
        raise RuntimeError(f'{error}: {seen}') from error
    finally:
        save(f'{case}-pipewire', seen)
    return seen


def unchanged(case, before, after, names=None, keys=('sink', 'source'), tolerance=ROUNDING):
    """`names`, or every node read before, keep their volumes and `keys` their defaults."""
    for entry in keys:
        if before[entry] != after[entry]:
            raise RuntimeError(f'{case}: the default {entry} changed: {before[entry]} -> {after[entry]}')
    for name in before['volumes'] if names is None else names:
        if not sound.same_volumes(before['volumes'][name], after['volumes'][name], tolerance):
            raise RuntimeError(f'{case}: {name} changed: {before["volumes"][name]} -> {after["volumes"][name]}')


def untouched(case, before, show=None):
    """Opening and closing the panel changes no default and no volume."""
    with Settings(case) as settings:
        if show is not None:
            show(settings)
        time.sleep(2)
        settings.guard()
        screenshot(case)
        save(f'{case}-open-pipewire', reading(before['volumes']))
        unchanged(case, before, reading(before['volumes']))
    time.sleep(1)
    after = reading(before['volumes'])
    save(f'{case}-pipewire', after)
    unchanged(case, before, after)


def flushed():
    """WirePlumber writes its state files a moment after the last change."""
    def stamps():
        return [(WIREPLUMBER_STATE / name).stat().st_mtime_ns for name in ('default-nodes', 'stream-properties')]
    end = time.monotonic() + 30
    before, quiet = stamps(), time.monotonic()
    while time.monotonic() - quiet < 4:
        if time.monotonic() > end:
            raise RuntimeError('persistence: WirePlumber never stopped writing its state')
        time.sleep(.2)
        now = stamps()
        if now != before:
            before, quiet = now, time.monotonic()


def app_volume(baseline):
    """One application's slider moves that application's stream only."""
    playing('app-volume-control')
    untouched('app-volume-control', baseline, Settings.open_levels)
    others = tuple(name for name in EVERY if name != FIRST_APP)

    def level(percent):
        return lambda now: all(abs(volume ** (1 / 3) * 100 - percent) < 1 for volume in now['volumes'][FIRST_APP])

    with Settings('app-volume') as settings:
        settings.open_levels()
        settings.move_level(APPS[FIRST_APP], APP_LEVEL)
        reaches('app-volume', level(APP_LEVEL), 'the stream did not follow its slider')
        # Give a write to a wrong target time to arrive.
        time.sleep(1)
        after = reading()
        save('app-volume-pipewire', after)
        if not level(APP_LEVEL)(after):
            raise RuntimeError(f'app-volume: the stream did not keep its level: {after}')
        unchanged('app-volume', baseline, after, names=others)
        playing('app-volume')
        screenshot('app-volume')
        settings.guard()
    baseline['volumes'][FIRST_APP] = after['volumes'][FIRST_APP]


def ring_bell():
    subprocess.run([sys.executable, '-c', BELL_CLIENT], env={**os.environ, 'GTK_A11Y': 'none'},
                   check=True, timeout=30)


def notify():
    identifier = BUS.call_sync(
        'org.freedesktop.Notifications', '/org/freedesktop/Notifications', 'org.freedesktop.Notifications', 'Notify',
        GLib.Variant('(susssasa{sv}i)', ('Tuna Sound Proof', 0, '', 'Tuna alert', '', [],
                                         {'sound-name': GLib.Variant('s', 'message-new-instant')}, -1)),
        None, Gio.DBusCallFlags.NONE, 5000, None).unpack()[0]
    return lambda: BUS.call_sync(
        'org.freedesktop.Notifications', '/org/freedesktop/Notifications', 'org.freedesktop.Notifications',
        'CloseNotification', GLib.Variant('(u)', (identifier,)), None, Gio.DBusCallFlags.NONE, 5000, None)


# Who plays which theme sound, and what makes it.
PLAYERS = {'compositor': ('bell-window-system', ring_bell), 'shell': ('message-new-instant', notify)}


def heard(case):
    """The channel volumes at which the next alert of each player sounds."""
    volumes = {}
    for player, (event, ask) in PLAYERS.items():
        path = OUT / f'{PHASE}-{case}-{player}-monitor.json'
        with path.open('w') as log:
            monitor = subprocess.Popen(['pw-dump', '--monitor', '--no-colors'], stdout=log)
        try:
            wait_for(lambda path=path: sound.monitor_updates(path.read_text()), f'{case}: pw-dump shows no graph')
            finish = ask()
            played = wait_for(lambda path=path, event=event: sound.played_alerts(
                sound.monitor_updates(path.read_text()), event), f'{case}: the {player} played no {event}')
            if finish is not None:
                finish()
        finally:
            monitor.terminate()
            monitor.wait(timeout=10)
        if len(played) != 1:
            raise RuntimeError(f'{case}: the {player} played {len(played)} alerts, not one')
        volumes[player] = played[0]
    save(f'{case}-alerts', volumes)
    return volumes


def alerts_at(case, percent):
    """Both players' next alerts sound at `percent` on every channel."""
    volumes = heard(case)
    for player, channels in volumes.items():
        if any(abs(volume ** (1 / 3) * 100 - percent) >= 1 for volume in channels):
            raise RuntimeError(f"{case}: the {player}'s alert played at {channels}, not at {percent}%")


def alert_volume(baseline):
    """The System Sounds slider sets the level of the next alerts only."""
    alerts_at('alert-volume-before', 100)
    stored = sound.system_sounds(graph())
    untouched('alert-volume-control', baseline, Settings.open_levels)
    if sound.system_sounds(graph()) != stored:
        raise RuntimeError('alert-volume-control: an untouched page stored a System Sounds level')
    alerts_at('alert-volume-control', 100)

    def follows(_):
        entry = sound.system_sounds(graph()) or {}
        return entry.get('volumes') and abs(sound.slider_percent(entry['volumes']) - ALERT_LEVEL) < 1

    with Settings('alert-volume') as settings:
        settings.open_levels()
        settings.move_level(SYSTEM_SOUNDS, ALERT_LEVEL)
        reaches('alert-volume', follows, 'the stored System Sounds level did not follow its slider')
        # Give a write to a wrong target time to arrive.
        time.sleep(1)
        unchanged('alert-volume', baseline, reading())
        playing('alert-volume')
        screenshot('alert-volume')
        settings.guard()
    alerts_at('alert-volume', ALERT_LEVEL)
    playing('alert-volume')
    after = reading()
    save('alert-volume-pipewire', after)
    unchanged('alert-volume', baseline, after)


def alert_volume_restored(restored):
    """The level is still there, and the page shows it, after the restart."""
    alerts_at('alert-volume-restored', ALERT_LEVEL)

    def shows(settings):
        settings.open_levels((SYSTEM_SOUNDS,))
        wait_for(lambda: abs(settings.level(SYSTEM_SOUNDS) - ALERT_LEVEL) < 1,
                 f'alert-volume-page: System Sounds does not show {ALERT_LEVEL}%')
    untouched('alert-volume-page', restored, shows)
    alerts_at('alert-volume-page', ALERT_LEVEL)


def alert_state():
    """The alert Settings has stored: `theme-name` and the user's sound themes."""
    value = subprocess.check_output(['gsettings', 'get', 'org.gnome.desktop.sound', 'theme-name'],
                                    text=True, timeout=10)
    return {'theme': value.strip().strip("'"),
            'files': sound.sound_files(SOUNDS)}


def same_alert(case, before):
    """No setting changed and no theme file was written since `before`."""
    after = alert_state()
    save(f'{case}-alert', after)
    if after != before:
        raise RuntimeError(f'{case}: the alert changed: {before} -> {after}')


def alert_stored(case, name):
    """Wait until Settings has stored the alert `name`, and return it."""
    target = ALERTS_DIR / f'{ALERTS[name]}.ogg'
    seen = {}

    def stored():
        seen.update(alert_state())
        return seen['theme'] == CUSTOM_THEME and sound.alert_target(seen['files'], CUSTOM_THEME) == str(target)
    try:
        wait_for(stored, f'{case}: Settings did not store the alert {name}')
    except RuntimeError as error:
        raise RuntimeError(f'{error}: {seen}') from error
    finally:
        save(f'{case}-alert', seen)
    if not target.is_file():
        raise RuntimeError(f'{case}: the stored alert {target} does not exist')
    return seen


def bell(case, theme):
    """Ring once from a client: exactly one player call, asking for `theme`."""
    wait_for(lambda: (scene().get('bell_policy') or {}).get('theme') == theme,
             f'{case}: the compositor never received the sound theme {theme}')

    def seen():
        calls = CALLS.read_text() if CALLS.exists() else ''
        return scene()['bell_rings'], sound.bell_themes(calls)
    rings, themes = seen()
    ring_bell()
    try:
        wait_for(lambda: seen()[0] > rings and len(seen()[1]) > len(themes), f'{case}: the bell asked for no sound')
        # A second ring or call would show by now.
        time.sleep(1)
    finally:
        after = seen()
        save(f'{case}-bell', {'rings': [rings, after[0]], 'themes': after[1], 'before': len(themes)})
    if after != (rings + 1, [*themes, theme]):
        raise RuntimeError(f'{case}: one bell for {theme} went from {(rings, themes)} to {after}')


def alert_chooser(baseline):
    """An alert chosen in Settings is the one the next bell asks for."""
    # The Sound panel has been open by now, but never its Alert Sound page.
    original = alert_state()
    save('alert-original-alert', original)
    if original['theme'] == CUSTOM_THEME or original['files']:
        raise RuntimeError(f'alert-original: an alert is already stored: {original}')
    bell('alert-original', original['theme'])

    # Settings 51 stores Click itself when the page opens without a stored
    # alert (cc_alert_chooser_page_init), so only a later opening can be the
    # untouched control.
    untouched('alert-first-open', baseline, lambda settings: settings.shows_alert(FIRST_ALERT))
    before = alert_stored('alert-first-open', FIRST_ALERT)
    bell('alert-first-open', CUSTOM_THEME)

    untouched('alert-control', baseline, lambda settings: settings.shows_alert(FIRST_ALERT))
    same_alert('alert-control', before)
    bell('alert-control', CUSTOM_THEME)

    with Settings('alert-choice') as settings:
        settings.shows_alert(FIRST_ALERT)
        settings.choose_alert(CHOSEN_ALERT)
        chosen = alert_stored('alert-choice', CHOSEN_ALERT)
        screenshot('alert-choice')
        settings.guard()
    same_alert('alert-choice', chosen)
    bell('alert-choice', CUSTOM_THEME)
    after = reading()
    save('alert-choice-pipewire', after)
    unchanged('alert-choice', baseline, after)
    return chosen


def initial():
    baseline = reaches('baseline', lambda now: now['sink'] == FIRST_SINK and now['source'] == FIRST_SOURCE
                       and all(now['volumes'][name] for name in EVERY), 'the fixture devices are not the defaults')
    for pair in ((FIRST_SINK, SECOND_SINK), (FIRST_SOURCE, SECOND_SOURCE), tuple(APPS)):
        levels = [sound.slider_percent(baseline['volumes'][name]) for name in pair]
        if abs(levels[0] - levels[1]) < 20:
            raise RuntimeError(f'baseline: {pair} do not have clearly different levels: {levels}')
    shell_follows('baseline', FIRST_SINK)
    untouched('negative-control', baseline)
    app_volume(baseline)
    alert_volume(baseline)
    alert = alert_chooser(baseline)

    with Settings('output') as settings:
        settings.choose('Output Device', SECOND_SINK)
        after = reaches('output', lambda now: now['sink'] == SECOND_SINK, 'the default sink did not follow Settings')
        unchanged('output', baseline, after, keys=('source',))
        screenshot('output')
        shell_follows('output', SECOND_SINK)
        settings.guard()

    with Settings('input') as settings:
        settings.choose('Input Device', SECOND_SOURCE)
        after = reaches('input', lambda now: now['source'] == SECOND_SOURCE, 'the default source did not follow Settings')
        unchanged('input', {**baseline, 'sink': SECOND_SINK}, after, keys=('sink',))
        screenshot('input')
        settings.guard()
    chosen = after
    others = tuple(name for name in EVERY if name != SECOND_SINK)

    def right(now):
        left, loud = now['volumes'][SECOND_SINK]
        # The panel lowers one side and leaves the other at its level.
        return (abs((left / loud) ** (1 / 3) - (1 - BALANCE)) < .02
                and abs(loud - chosen['volumes'][SECOND_SINK][1]) <= ROUNDING)

    with Settings('balance') as settings:
        settings.move_slider('Balance', BALANCE)
        after = reaches('balance-right', right, 'the left channel did not drop below the right one')
        unchanged('balance-right', chosen, after, names=others)
        screenshot('balance-right')
        shell_follows('balance-right', SECOND_SINK)
        settings.move_slider('Balance', 0)
        after = reaches('balance-centre', lambda now: sound.same_volumes(
            now['volumes'][SECOND_SINK], chosen['volumes'][SECOND_SINK], ROUNDING),
            'the channels are not equal again at the centre')
        left, loud = after['volumes'][SECOND_SINK]
        if abs(left - loud) > 1e-6:
            raise RuntimeError(f'balance-centre: channels differ: {left} and {loud}')
        unchanged('balance-centre', chosen, after)
        screenshot('balance-centre')
        settings.move_slider('Balance', BALANCE)
        after = reaches('balance-kept', right, 'the balance did not move off centre again')
        unchanged('balance-kept', chosen, after, names=others)
        settings.guard()

    # Settings is closed: the shell's own slider scales both channels.
    before = reading()
    unchanged('shell-balance', after, before)

    def scaled(target):
        def accepted(now):
            volumes = now['volumes'][SECOND_SINK]
            return (abs(sound.slider_percent(volumes) - target) <= 1
                    and sound.same_balance(before['volumes'][SECOND_SINK], volumes))
        return accepted
    target = shell_slider('shell-balance') - SHELL_STEPS
    move_shell_slider('shell-balance', target)
    after = reaches('shell-balance', scaled(target), f'the shell slider did not reach {target} with the balance kept')
    unchanged('shell-balance', before, after, names=others)
    # At zero no channel holds the ratio: it returns with the level.
    move_shell_slider('shell-zero', 0)
    after = reaches('shell-zero', lambda now: now['volumes'][SECOND_SINK] == [0, 0],
                    'the shell slider did not silence both channels')
    unchanged('shell-zero', before, after, names=others)
    move_shell_slider('shell-raised', SHELL_RAISED)
    after = reaches('shell-raised', scaled(SHELL_RAISED),
                    f'the balance did not return at {SHELL_RAISED} after zero')
    unchanged('shell-raised', before, after, names=others)
    # Closes quick settings; the last key's write has landed by then.
    shell_follows('shell-raised', SECOND_SINK)
    flushed()
    final = reading()
    save('final', final)
    if not scaled(SHELL_RAISED)(final):
        raise RuntimeError(f'shell-raised: the level or balance did not hold: {final}')
    unchanged('shell-raised', before, final, names=others)
    same_alert('final', alert)


def restarted():
    previous = json.loads((OUT / 'initial-session.json').read_text())
    if (SESSION['pid'], SESSION['start_ticks']) == (previous['pid'], previous['start_ticks']) \
            or SESSION['parent'] == previous['parent'] or SESSION['sha256'] != previous['sha256']:
        raise RuntimeError('persistence: the same compositor and shell did not genuinely restart')
    alert = json.loads((OUT / 'initial-final-alert.json').read_text())
    same_alert('persistence', alert)
    bell('persistence', CUSTOM_THEME)
    kept = json.loads((OUT / 'initial-final.json').read_text())
    if kept['sink'] != SECOND_SINK or kept['source'] != SECOND_SOURCE:
        raise RuntimeError(f'persistence: the first session ended on other devices: {kept}')
    restored = reaches('persistence', lambda now: not [
        name for name in NODES if not sound.same_volumes(now['volumes'][name], kept['volumes'][name], ROUNDING)]
        and now['sink'] == kept['sink'] and now['source'] == kept['source'],
        f'the choices and volumes did not return to {kept}')
    shell_follows('persistence', SECOND_SINK)

    def shows(settings):
        for row, name in (('Output Device', SECOND_SINK), ('Input Device', SECOND_SOURCE)):
            wait_for(lambda row=row, name=name: settings.selected(row) == LABELS[name],
                     f'persistence-panel: {row} does not show {LABELS[name]}')
        wait_for(lambda: abs((settings.slider('Balance') or 0) - BALANCE) < .02,
                 'persistence-panel: the Balance slider is not where it was left')
    untouched('persistence-panel', restored, shows)
    alert_volume_restored(restored)
    untouched('persistence-alert', restored, lambda settings: settings.shows_alert(CHOSEN_ALERT))
    same_alert('persistence-alert', alert)

    with Settings('vanished') as settings:
        node = sound.named_node(graph(), SECOND_SINK)['id']
        subprocess.run(['pw-cli', 'destroy', str(node)], check=True, timeout=10)
        after = reaches('vanished', lambda now: now['volumes'][SECOND_SINK] is None and now['sink'] == FIRST_SINK,
                        'the default did not fall back to the remaining sink')
        unchanged('vanished', restored, after, names=(FIRST_SINK, FIRST_SOURCE, SECOND_SOURCE), keys=('source',))
        wait_for(lambda: settings.selected('Output Device') == LABELS[FIRST_SINK],
                 'vanished: Settings does not show the remaining output')
        screenshot('vanished')
        shell_follows('vanished', FIRST_SINK)
        settings.guard()


def surround_reading():
    now = graph()
    return {**sound.summary(now, (*NODES, SURROUND_SINK)), 'channels': sound.channels(now, SURROUND_SINK)}


def add_surround_sink():
    """Add the six-channel output beside the default stereo one, every
    channel at the same level, and return the reading once that holds."""
    # An explicit default, so that the new device cannot take over by itself.
    first = sound.named_node(graph(), FIRST_SINK)['id']
    subprocess.run(['wpctl', 'set-default', str(first)], check=True, timeout=10)
    wait_for(lambda: sound.default_node(graph(), sound.CONFIGURED_SINK) == FIRST_SINK,
             'surround-baseline: the stereo sink is not the configured default')
    # The arguments of create_node in sound-run.sh, with six channels.
    positions = (*FRONT, LFE, *REAR)
    subprocess.run(['pw-cli', 'create-node', 'adapter',
                    f'{{ factory.name=support.null-audio-sink node.name={SURROUND_SINK}'
                    f' node.description="{SURROUND_LABEL}" media.class=Audio/Sink object.linger=true'
                    f' audio.position=[{" ".join(positions)}] }}'], check=True, timeout=10)
    node = wait_for(lambda: sound.named_node(graph(), SURROUND_SINK), 'surround-baseline: the sink never appeared')
    LABELS[SURROUND_SINK] = SURROUND_LABEL
    rejected = None

    def held():
        nonlocal rejected
        # As baseline_level in sound-run.sh: WirePlumber may undo an early write.
        write = subprocess.run(sound.level_command(node['id'], len(positions), SURROUND_LEVEL),
                               capture_output=True, text=True, timeout=10)
        error = sound.pw_cli_error(write.returncode, write.stderr)
        if error:
            raise RuntimeError(f'surround-baseline: the volume write failed: {error}')
        time.sleep(.5)
        try:
            now = surround_reading()
            problem = sound.off_level(now['channels'], SURROUND_LEVEL, ROUNDING)
        except ValueError as unreadable:  # no volumes yet, or not one per channel
            problem = str(unreadable)
        if problem is None:
            return now
        if problem != rejected:
            print(f'surround-baseline: rejected: {problem}', flush=True)
            rejected = problem
        return None
    baseline = wait_for(held, 'surround-baseline: the sink kept no baseline')
    save('surround-baseline-pipewire', baseline)
    if baseline['channels'].keys() != {*FRONT, *REAR, LFE}:
        raise RuntimeError(f'surround-baseline: the sink has other channels: {baseline}')
    if (baseline['sink'], baseline['source']) != (FIRST_SINK, SECOND_SOURCE):
        raise RuntimeError(f'surround-baseline: the new sink changed a default: {baseline}')
    return baseline


def surround():
    """The surround case, whose failure also logs the six channels."""
    try:
        surround_case()
    except Exception:
        for line in sound.failure_report({'PipeWire': surround_reading}):
            print(f'surround: {line}', flush=True)
        raise


def surround_case():
    """Fade and Subwoofer show for a six-channel output only, and each moves
    only its own channels."""
    baseline = add_surround_sink()
    others = tuple(name for name in baseline['volumes'] if name != SURROUND_SINK)

    def both(settings):
        return settings.slider('Fade') is not None and settings.slider('Subwoofer') is not None

    with Settings('surround-choice') as settings:
        # The control: a stereo output has a balance and nothing else.
        wait_for(lambda: settings.selected('Output Device') == LABELS[FIRST_SINK]
                 and settings.slider('Balance') is not None,
                 'surround-choice: Settings does not show the stereo output and its Balance')
        time.sleep(1)
        shown = [name for name in ('Fade', 'Subwoofer') if settings.slider(name) is not None]
        if shown:
            raise RuntimeError(f'surround-choice: a stereo output shows {shown}')
        screenshot('surround-stereo')
        settings.choose('Output Device', SURROUND_SINK)
        chosen = reaches('surround-choice', lambda now: now['sink'] == SURROUND_SINK,
                         'the default sink did not follow Settings', surround_reading)
        unchanged('surround-choice', baseline, chosen, keys=('source',))
        wait_for(lambda: both(settings), 'surround-choice: the surround output shows no Fade and Subwoofer')
        screenshot('surround-choice')
        settings.guard()

    def shows(settings):
        wait_for(lambda: settings.selected('Output Device') == SURROUND_LABEL and both(settings),
                 'surround-control: Settings does not show the surround output with Fade and Subwoofer')
    untouched('surround-control', chosen, shows)

    def moved(now):
        return sound.changed_channels(chosen['channels'], now['channels'], ROUNDING)

    def settles(case, expected, label):
        """`expected` comes true and stays so, and no other device changes."""
        reaches(case, expected, label, surround_reading)
        # Give a write to a wrong target time to arrive.
        time.sleep(1)
        after = surround_reading()
        save(f'{case}-pipewire', after)
        if not expected(after):
            raise RuntimeError(f'{case}: the channels did not keep their levels: {after}')
        unchanged(case, chosen, after, names=others)
        screenshot(case)

    def faded(now):
        levels = now['channels']
        return moved(now) == set(FRONT) and all(
            abs((levels[front] / levels[rear]) ** (1 / 3) - (1 + FADE)) < .02 for front in FRONT for rear in REAR)

    def lowered(now):
        return moved(now) == {LFE} and abs(now['channels'][LFE] ** (1 / 3) * 100 - SUBWOOFER_LEVEL) < 1

    with Settings('surround') as settings:
        settings.move_slider('Fade', FADE)
        settles('surround-fade', faded, f'Fade did not lower {FRONT} alone')
        # FL, the first channel, is now below the loudest one.
        shell_follows('surround-fade', SURROUND_SINK)
        settings.move_slider('Fade', 0)
        settles('surround-centre', lambda now: not moved(now), 'the channels did not return at the centre')
        settings.move_slider('Subwoofer', SUBWOOFER_LEVEL, .6, unit=PULSE_NORM / 100)
        settles('surround-subwoofer', lowered, f'Subwoofer did not lower {LFE} alone')
        settings.guard()


PHASE = sys.argv[1]
PHASES = {'initial': initial, 'restarted': restarted, 'surround': surround}
if PHASE not in PHASES:
    raise SystemExit(f'unknown phase {PHASE}')
wait_for(lambda: bus_call('NameHasOwner', '(s)', ('org.gnome.Shell',)), 'the GTK shell did not start', 30)
SESSION = bus_identity('org.gnome.Shell', SHELL)
HOST = process_identity(SESSION['parent'], COMPOSITOR)
save('session', SESSION)
PHASES[PHASE]()
