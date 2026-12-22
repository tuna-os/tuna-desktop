// GNOME 51 reference Orca session for Tuna Desktop's spoken-navigation gates.
// Run as: gnome-shell --headless --wayland --virtual-monitor WxH --automation-script orca.js
// (tests/gnome-reference/run.sh GREF_SCRIPT=orca.js; scripts/tuna-gnome-reference --orca)
//
// Turns Orca on through GNOME's screen-reader-enabled setting, then uses a
// virtual keyboard to walk the dash, open and close the app grid, walk the
// calendar and cycle the Ctrl+Alt+Tab group switcher (on the desktop and in
// the overview). Each part starts from the desktop, not the overview GNOME
// opens at login. Everything Orca says reaches OUT/spoken.log through the
// speech-dispatcher module run.sh configures; before each step this script
// appends a "=== <step>" line to the same file, the format
// scripts/lib/tuna-orca-speech.py section() reads. It asserts no utterance:
// the log is the reference the G-ORCA-SPEECH gates are derived from.
import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as Scripting from 'resource:///org/gnome/shell/ui/scripting.js';

Gio._promisify(Gio.DBusConnection.prototype, 'call', 'call_finish');

const OUT = GLib.getenv('GREF_OUT') ?? '/out';
const SPOKEN = `${OUT}/spoken.log`;
const ORCA_NAMES = ['org.gnome.Orca1.Service', 'org.gnome.Orca.Service'];

// Marks the start of a step: everything Orca says from here belongs to it.
// The job log also gets whether the overview is open as the step starts.
function mark(name) {
    const file = Gio.File.new_for_path(SPOKEN);
    const stream = file.append_to(Gio.FileCreateFlags.NONE, null);
    stream.write_all(new TextEncoder().encode(`=== ${name}\n`), null);
    stream.close(null);
    print(`GREF orca step ${name} overview.visible=${Main.overview.visible}`);
}

let keyboard = null;
function device() {
    keyboard ??= global.stage.context.get_backend().get_default_seat()
        .create_virtual_device(Clutter.InputDeviceType.KEYBOARD_DEVICE);
    return keyboard;
}

async function press(keys) {
    for (const key of keys) {
        device().notify_keyval(GLib.get_monotonic_time(), key, Clutter.KeyState.PRESSED);
        await Scripting.sleep(80);
    }
}

async function release(keys) {
    for (const key of [...keys].reverse()) {
        device().notify_keyval(GLib.get_monotonic_time(), key, Clutter.KeyState.RELEASED);
        await Scripting.sleep(80);
    }
}

// As capture.js: press the keys in order, release them in reverse, then let
// Orca finish speaking.
async function chord(keys) {
    await press(keys);
    await release(keys);
    await Scripting.sleep(1500);
}

async function nameOwned(name) {
    const reply = await Gio.DBus.session.call('org.freedesktop.DBus', '/org/freedesktop/DBus',
        'org.freedesktop.DBus', 'NameHasOwner', new GLib.Variant('(s)', [name]),
        null, Gio.DBusCallFlags.NONE, -1, null);
    return reply.deepUnpack()[0];
}

async function orcaOwner() {
    for (const name of ORCA_NAMES) {
        if (await nameOwned(name))
            return name;
    }
    return null;
}

async function waitForOrca(seconds) {
    for (let i = 0; i < seconds * 2; i++) {
        const name = await orcaOwner();
        if (name)
            return name;
        await Scripting.sleep(500);
    }
    return null;
}

// GNOME starts Orca from its a11y settings daemon under gnome-session; this
// headless shell runs without one, so if the setting alone does not bring
// Orca up, start it directly, as that daemon's service would.
async function startOrca() {
    new Gio.Settings({schema_id: 'org.gnome.desktop.a11y.applications'})
        .set_boolean('screen-reader-enabled', true);
    let name = await waitForOrca(10);
    if (name) {
        print(`GREF orca started by the setting: ${name}`);
    } else {
        for (const key of ['WAYLAND_DISPLAY', 'DBUS_SESSION_BUS_ADDRESS', 'AT_SPI_BUS_ADDRESS',
            'XDG_RUNTIME_DIR', 'XDG_CURRENT_DESKTOP', 'GTK_MODULES', 'NO_AT_BRIDGE'])
            print(`GREF orca env ${key}=${GLib.getenv(key)}`);
        // Orca's output goes to OUT/orca.log so a refused or crashed Orca
        // leaves its reason behind.
        const launcher = new Gio.SubprocessLauncher({flags: Gio.SubprocessFlags.NONE});
        launcher.set_stdout_file_path(`${OUT}/orca.log`);
        launcher.set_stderr_file_path(`${OUT}/orca.log`);
        launcher.spawnv(['orca']);
        name = await waitForOrca(60);
        if (!name)
            throw new Error('Orca never appeared on the session bus');
        print(`GREF orca started directly: ${name}`);
    }
    // Let it present its startup speech before the first step's marker.
    await Scripting.sleep(5000);
}

// The ordered journey; every name here is a "=== <name>" marker in spoken.log.
async function step(name, action) {
    mark(name);
    await action();
    // Orca's last words for the step land before the next marker.
    await Scripting.sleep(1500);
}

// GNOME opens the overview at login, and one Escape leaves the app grid for
// the window picker: hide the overview so the next part starts from the
// desktop.
async function showDesktop() {
    if (Main.overview.visible)
        Main.overview.hide();
    await Scripting.sleep(1500);
}

// Hold Ctrl+Alt, tap Tab past every group, release.
async function cycleGroups() {
    const held = [Clutter.KEY_Control_L, Clutter.KEY_Alt_L];
    await press(held);
    for (let i = 0; i < 6; i++) {
        await chord([Clutter.KEY_Tab]);
        await Scripting.sleep(700);
    }
    await release(held);
}

export async function run() {
    try {
        await runSession();
    } catch (e) {
        print(`GREF orca error: ${e.message}`);
        print(e.stack);
        throw e;
    }
}

async function runSession() {
    await Scripting.disableHelperAutoExit();
    await Scripting.sleep(3000);
    await showDesktop();
    await startOrca();

    // The dash: Super opens the overview, a quick Ctrl+Alt+Tab picks its
    // first group (the Dash), Right walks the dash's items.
    await step('overview', () => chord([Clutter.KEY_Super_L]));
    await step('dash-enter', () =>
        chord([Clutter.KEY_Control_L, Clutter.KEY_Alt_L, Clutter.KEY_Tab]));
    await step('dash-first', () => chord([Clutter.KEY_Right]));
    await step('dash-second', () => chord([Clutter.KEY_Right]));
    await step('dash-close', () => chord([Clutter.KEY_Escape]));

    // The app grid, opened and closed only: no app tile takes the focus.
    await showDesktop();
    await step('app-grid', () => chord([Clutter.KEY_Super_L, Clutter.KEY_a]));
    await step('app-grid-close', () => chord([Clutter.KEY_Escape]));

    // The calendar (the notification and calendar popover). Super+V focuses
    // the message list's Clear button. Tab then goes to the today button,
    // Previous month, the month, Next month and the weekday headings, today's
    // weekday first; all seven headings come before the days. Arrows go by
    // position, so Down moves from the heading to the first day under it, and
    // Down again to the same weekday a week later. Not Right: on the last day
    // of the week it would leave the calendar.
    await showDesktop();
    await step('calendar', () => chord([Clutter.KEY_Super_L, Clutter.KEY_v]));
    await step('calendar-tab', () => chord([Clutter.KEY_Tab]));
    await step('calendar-tab-2', () => chord([Clutter.KEY_Tab]));
    await step('calendar-tab-3', () => chord([Clutter.KEY_Tab]));
    await step('calendar-tab-4', () => chord([Clutter.KEY_Tab]));
    await step('calendar-tab-5', () => chord([Clutter.KEY_Tab]));
    await step('calendar-day', () => chord([Clutter.KEY_Down]));
    await step('calendar-arrow', () => chord([Clutter.KEY_Down]));
    await step('calendar-close', () => chord([Clutter.KEY_Escape]));

    // The group switcher, on the desktop and then with the overview open
    // (its groups differ). The second step's speech starts with Super's.
    await showDesktop();
    await step('group-switcher', cycleGroups);
    await showDesktop();
    await step('group-switcher-overview', async () => {
        await chord([Clutter.KEY_Super_L]);
        await Scripting.sleep(1500);
        await cycleGroups();
    });

    print('GREF orca done');
}
