// GNOME 51 reference Orca session for Tuna Desktop's spoken-navigation gates.
// Run as: gnome-shell --headless --wayland --virtual-monitor WxH --automation-script orca.js
// (tests/gnome-reference/run.sh GREF_SCRIPT=orca.js; scripts/tuna-gnome-reference --orca)
//
// Turns Orca on through GNOME's screen-reader-enabled setting, then uses a
// virtual keyboard to walk the dash, open and close the app grid, walk the
// calendar and cycle the Ctrl+Alt+Tab group switcher (on the desktop and in
// the overview). Then, with two probe windows open, it walks what
// scripts/tuna-orca-speech-proof walks in Tuna Desktop: the top bar, the
// overview search, the window previews, the app grid's tiles, quick settings,
// Alt+Tab and a notification. Last, it opens and closes the Run dialog
// (run-dialog, run-dialog-close), opens the Log Out dialog, moves between its
// buttons with Tab and leaves it with Escape (logout-dialog, logout-tab,
// logout-tab-2, logout-close). Then the real gnome-keyring asks for a locked
// login keyring's password (scripts/lib/tuna-keyring-prompt-client.sh), so
// GNOME raises its own prompt: the script moves the focus with Tab and leaves
// it with Escape (keyring-dialog, keyring-tab, keyring-tab-2, keyring-close),
// typing nothing and never unlocking. Then, with a third probe window (Gamma),
// a virtual pointer moves onto the top bar's Activities button and onto the
// window's button, first with Orca mouse review off (mouse-off-activities,
// mouse-off-window), then on (mouse-activities, mouse-window); mouse-review-on
// stores the setting and sends Orca one SIGHUP to load it. Silence is a valid
// recording. Finally it walks the lock screen: lock,
// raise the unlock prompt (lock-prompt), type a throwaway string that is never
// submitted (lock-type) and go back to the curtain (lock-leave). GDM here is
// a stub, so the password question is set by this script. Each part starts
// from the desktop, not the overview GNOME opens at login. Everything Orca
// says reaches OUT/spoken.log through the speech-dispatcher module run.sh
// configures; before each step this script appends a "=== <step>" line to the
// same file, the format scripts/lib/tuna-orca-speech.py section() reads. It
// asserts no utterance: the log is the reference the G-ORCA-SPEECH gates are
// derived from.
import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import St from 'gi://St';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as ModalDialog from 'resource:///org/gnome/shell/ui/modalDialog.js';
import * as Scripting from 'resource:///org/gnome/shell/ui/scripting.js';

Gio._promisify(Gio.DBusConnection.prototype, 'call', 'call_finish');

const OUT = GLib.getenv('GREF_OUT') ?? '/out';
const SPOKEN = `${OUT}/spoken.log`;
const SIGTERM = 15;
const ORCA_NAMES = ['org.gnome.Orca1.Service', 'org.gnome.Orca.Service'];

// Marks the start of a step: everything Orca says from here belongs to it.
// The job log also gets whether the overview is open and which window has the
// focus as the step starts.
function mark(name) {
    const file = Gio.File.new_for_path(SPOKEN);
    const stream = file.append_to(Gio.FileCreateFlags.NONE, null);
    stream.write_all(new TextEncoder().encode(`=== ${name}\n`), null);
    stream.close(null);
    print(`GREF orca step ${name} overview.visible=${Main.overview.visible} ` +
        `focus=${global.display.focus_window?.get_title() ?? 'none'}`);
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

// The windows scripts/tuna-orca-speech-proof opens, one at a time so they map
// in order.
const probes = [];
async function openProbe(title) {
    probes.push(Gio.Subprocess.new(
        ['/usr/bin/python3', '/proof-lib/tuna-orca-speech.py', 'window', title],
        Gio.SubprocessFlags.NONE));
    const mapped = () => global.get_window_actors()
        .some(actor => actor.meta_window.get_title() === title);
    for (let t = 0; t < 300 && !mapped(); t++)
        await Scripting.sleep(100);
    if (!mapped())
        throw new Error(`probe window ${title} never mapped`);
    // Orca reads the new window before anything else happens.
    await Scripting.sleep(2000);
}

// Releases the Alt that the switcher steps hold, once.
let altReleased = false;
async function releaseAlt() {
    if (altReleased)
        return;
    altReleased = true;
    await release([Clutter.KEY_Alt_L]);
}

async function notify() {
    await Gio.DBus.session.call('org.freedesktop.Notifications',
        '/org/freedesktop/Notifications', 'org.freedesktop.Notifications', 'Notify',
        new GLib.Variant('(susssasa{sv}i)', ['Tuna Proof', 0, '',
            'Build finished', 'All tests passed', [], {}, -1]),
        null, Gio.DBusCallFlags.NONE, -1, null);
}

// Opens the Log Out dialog as gnome-session does, on the shell's own D-Bus
// object: type 0 (log out), closing by itself after 60 seconds. This container
// has no gnome-session (GDM and logind are stubs), so the quick-settings
// "Log Out…" item has nobody to ask, and nothing here can be logged out.
async function openLogoutDialog() {
    await Gio.DBus.session.call('org.gnome.Shell',
        '/org/gnome/SessionManager/EndSessionDialog',
        'org.gnome.SessionManager.EndSessionDialog', 'Open',
        new GLib.Variant('(uuuao)', [0, 0, 60, []]),
        null, Gio.DBusCallFlags.NONE, -1, null);
}

// Whether GNOME's keyring prompt is up: a mapped prompt-dialog, and how many
// entries it holds. null when none is.
function keyringEntries() {
    let entries = null;
    const walk = (actor, inside) => {
        if (!actor.mapped)
            return;
        if (actor instanceof St.Widget && actor.has_style_class_name('prompt-dialog')) {
            inside = true;
            entries ??= 0;
        }
        if (inside && actor instanceof St.Entry)
            entries++;
        for (const child of actor.get_children())
            walk(child, inside);
    };
    walk(global.stage, false);
    return entries;
}

// Orca mouse review, stored where Orca 51 reads it.
const MOUSE_SCHEMA = 'org.gnome.Orca.MouseReview';
const MOUSE_PATH = '/org/gnome/orca/default/mouse-review/';

function setMouseReview(enabled) {
    new Gio.Settings({schema_id: MOUSE_SCHEMA, path: MOUSE_PATH}).set_boolean('enabled', enabled);
    Gio.Settings.sync();
    // Read back by another process, as Orca reads it.
    const reader = Gio.Subprocess.new(
        ['gsettings', 'get', `${MOUSE_SCHEMA}:${MOUSE_PATH}`, 'enabled'],
        Gio.SubprocessFlags.STDOUT_PIPE);
    const [, stdout] = reader.communicate_utf8(null, null);
    if (stdout.trim() !== `${enabled}`)
        throw new Error(`mouse review reads '${stdout.trim()}' after setting it to ${enabled}`);
}

async function orcaPid() {
    const name = await orcaOwner();
    if (!name)
        throw new Error('Orca is gone from the session bus');
    const reply = await Gio.DBus.session.call('org.freedesktop.DBus', '/org/freedesktop/DBus',
        'org.freedesktop.DBus', 'GetConnectionUnixProcessID', new GLib.Variant('(s)', [name]),
        null, Gio.DBusCallFlags.NONE, -1, null);
    return reply.deepUnpack()[0];
}

let pointer = null;
function movePointer([x, y]) {
    pointer ??= global.stage.context.get_backend().get_default_seat()
        .create_virtual_device(Clutter.InputDeviceType.POINTER_DEVICE);
    pointer.notify_absolute_motion(GLib.get_monotonic_time(), x, y);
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

    // The surfaces scripts/tuna-orca-speech-proof gates, over its two windows.
    await showDesktop();
    try {
        for (const title of ['Alpha', 'Beta'])
            await openProbe(title);

        // The top bar: a quick Ctrl+Alt+Tab picks it on the desktop.
        await showDesktop();
        await step('panel', () => chord([Clutter.KEY_Control_L, Clutter.KEY_Alt_L, Clutter.KEY_Tab]));
        await step('panel-next', () => chord([Clutter.KEY_Right]));
        await step('panel-leave', () => chord([Clutter.KEY_Escape]));

        // Search: run.sh installs the two apps "probe" finds. Tab goes to the
        // second result and Shift+Tab back to the first; one Escape clears
        // the search, the next closes the overview.
        await showDesktop();
        await step('search', () => chord([Clutter.KEY_Super_L]));
        await step('search-type', async () => {
            for (const key of [Clutter.KEY_p, Clutter.KEY_r, Clutter.KEY_o, Clutter.KEY_b, Clutter.KEY_e])
                await chord([key]);
        });
        await step('search-next', () => chord([Clutter.KEY_Tab]));
        await step('search-default', () => chord([Clutter.KEY_Shift_L, Clutter.KEY_Tab]));
        await step('search-clear', () => chord([Clutter.KEY_Escape]));
        await step('search-close', () => chord([Clutter.KEY_Escape]));

        // The window previews.
        await showDesktop();
        await step('previews', () => chord([Clutter.KEY_Super_L]));
        await step('previews-first', () => chord([Clutter.KEY_Tab]));
        await step('previews-next', () => chord([Clutter.KEY_Right]));
        await step('previews-back', () => chord([Clutter.KEY_Left]));
        await step('previews-up', () => chord([Clutter.KEY_Up]));
        await step('previews-close', () => chord([Clutter.KEY_Escape]));

        // The app grid's tiles.
        await showDesktop();
        await step('grid', () => chord([Clutter.KEY_Super_L, Clutter.KEY_a]));
        await step('grid-first', () => chord([Clutter.KEY_Tab]));
        await step('grid-next', () => chord([Clutter.KEY_Right]));
        await step('grid-up', () => chord([Clutter.KEY_Up]));
        await step('grid-close', () => chord([Clutter.KEY_Escape]));

        // Quick settings.
        await showDesktop();
        await step('qs', () => chord([Clutter.KEY_Super_L, Clutter.KEY_s]));
        await step('qs-next', () => chord([Clutter.KEY_Tab]));
        await step('qs-next-2', () => chord([Clutter.KEY_Tab]));
        await step('qs-close', () => chord([Clutter.KEY_Escape]));

        // Alt+Tab, with Alt held across the steps.
        await showDesktop();
        try {
            await step('switcher', async () => {
                await press([Clutter.KEY_Alt_L]);
                await chord([Clutter.KEY_Tab]);
            });
            await step('switcher-next', () => chord([Clutter.KEY_Tab]));
            await step('switcher-release', releaseAlt);
        } finally {
            await releaseAlt();
        }

        // A notification: its arrival, then Super+N while the banner is up
        // (four seconds).
        await showDesktop();
        await step('notify', notify);
        await step('notify-focus', () => chord([Clutter.KEY_Super_L, Clutter.KEY_n]));
        await step('notify-close', () => chord([Clutter.KEY_Escape]));
    } finally {
        for (const probe of probes)
            probe.send_signal(SIGTERM);
    }

    // Last, so a failure here leaves every section above recorded.
    await showDesktop();
    await step('run-dialog', () => chord([Clutter.KEY_Alt_L, Clutter.KEY_F2]));
    await step('run-dialog-close', () => chord([Clutter.KEY_Escape]));
    // The Log Out dialog. Only Tab and Escape: no button is ever activated.
    await showDesktop();
    await step('logout-dialog', openLogoutDialog);
    await step('logout-tab', () => chord([Clutter.KEY_Tab]));
    await step('logout-tab-2', () => chord([Clutter.KEY_Tab]));
    await step('logout-close', () => chord([Clutter.KEY_Escape]));
    if (Main.endSessionDialog.state !== ModalDialog.State.CLOSED)
        throw new Error('Escape left the Log Out dialog up');
    // The keyring prompt. The dialog is GNOME's own, asked for by the real
    // gnome-keyring: nothing here creates or shows it, types in it or unlocks.
    // A failure is rethrown only after the lock screen is recorded.
    await showDesktop();
    let keyringError = null;
    try {
        let client = null;
        try {
            await step('keyring-dialog', async () => {
                client = Gio.Subprocess.new(['/bin/sh', '/proof-lib/tuna-keyring-prompt-client.sh', 'unlock',
                    GLib.get_user_runtime_dir()], Gio.SubprocessFlags.NONE);
                for (let t = 0; t < 300 && keyringEntries() !== 1; t++)
                    await Scripting.sleep(100);
                if (keyringEntries() !== 1)
                    throw new Error('no keyring dialog with a password entry in 30 s');
            });
            await step('keyring-tab', () => chord([Clutter.KEY_Tab]));
            await step('keyring-tab-2', () => chord([Clutter.KEY_Tab]));
            await step('keyring-close', () => chord([Clutter.KEY_Escape]));
            if (keyringEntries() !== null)
                throw new Error('Escape left the keyring dialog up');
        } finally {
            client?.force_exit();
        }
    } catch (e) {
        keyringError = e;
        print(`GREF orca keyring error: ${e.message}`);
    }
    // Mouse review. As with the keyring, a failure is rethrown only after the
    // lock screen is recorded.
    await showDesktop();
    let mouseError = null;
    try {
        const opened = probes.length;
        try {
            await openProbe('Gamma');
            const rect = global.get_window_actors()
                .find(actor => actor.meta_window.get_title() === 'Gamma').meta_window.get_frame_rect();
            const activities = Main.panel.statusArea.activities;
            const [left, top] = activities.get_transformed_position();
            const [width, height] = activities.get_size();
            const targets = {
                activities: [Math.round(left + width / 2), Math.round(top + height / 2)],
                // The window's only child is its button.
                window: [Math.round(rect.x + rect.width / 2), Math.round(rect.y + rect.height / 2)],
            };
            // Empty desktop: the left edge, half way down, below the top bar.
            const park = [10, Math.round(global.stage.height / 2)];
            if (park[0] >= rect.x && park[0] < rect.x + rect.width &&
                park[1] >= rect.y && park[1] < rect.y + rect.height)
                throw new Error('the Gamma window covers the place the pointer parks');
            for (const [name, at] of Object.entries({...targets, park}))
                print(`GREF orca mouse target ${name} ${at.join(',')}`);
            const onto = at => async () => {
                movePointer(at);
                await Scripting.sleep(3000);
            };
            // Each step starts with the pointer parked on empty desktop.
            const parkPointer = async () => {
                movePointer(park);
                await Scripting.sleep(1500);
            };
            try {
                setMouseReview(false);
                await parkPointer();
                await step('mouse-off-activities', onto(targets.activities));
                await parkPointer();
                await step('mouse-off-window', onto(targets.window));
                await parkPointer();
                await step('mouse-review-on', async () => {
                    const pid = await orcaPid();
                    setMouseReview(true);
                    // Orca applies the setting when it loads its settings: at
                    // startup or on SIGHUP (51.2, orca.py load_user_settings).
                    // Once only: Orca 50.3 does not survive a second one.
                    Gio.Subprocess.new(['/bin/sh', '-c', 'kill -HUP "$1"', 'sh', `${pid}`],
                        Gio.SubprocessFlags.NONE).wait_check(null);
                    await Scripting.sleep(5000);
                    if (await orcaPid() !== pid)
                        throw new Error('Orca was replaced while reloading its settings');
                });
                await parkPointer();
                await step('mouse-activities', onto(targets.activities));
                await parkPointer();
                await step('mouse-window', onto(targets.window));
                await parkPointer();
                // A reader that died would be silent too.
                await orcaPid();
            } finally {
                movePointer(park);
                setMouseReview(false);
            }
        } finally {
            for (const probe of probes.slice(opened))
                probe.send_signal(SIGTERM);
        }
    } catch (e) {
        mouseError = e;
        print(`GREF orca mouse review error: ${e.message}`);
    }
    await showDesktop();
    // The lock screen, as scripts/tuna-orca-speech-proof's G-ORCA-SPEECH-LOCK
    // walks it, up to the unlock: there is no PAM conversation to submit to.
    const shield = Main.screenShield;
    if (!shield)
        throw new Error('no screen shield to lock');
    await step('lock', async () => {
        shield.lock(false);
        await Scripting.sleep(3000);
        // As capture.js: without gnome-settings-daemon the shield stays
        // faded to black (its blanking lightbox).
        shield._shortLightbox?.lightOff(0);
        shield._longLightbox?.lightOff(0);
        shield.showDialog();
    });
    const dialog = shield._dialog;
    if (!dialog)
        throw new Error('the screen shield has no unlock dialog');
    // As capture.js: the stubbed display manager fails every verification,
    // which would send the dialog back to the curtain. Unlike capture.js this
    // script leaves the prompt again, and Escape returns through the same
    // _fail. The prompt binds it when lock-prompt creates it, so the wrapper
    // is released by a flag, not by reassigning _fail.
    const fail = dialog._fail.bind(dialog);
    let keepPrompt = true;
    dialog._fail = () => {
        if (!keepPrompt)
            fail();
    };
    await step('lock-prompt', async () => {
        await chord([Clutter.KEY_Return]);
        if (!dialog._authPrompt)
            throw new Error('Return raised no unlock prompt');
        if (dialog._activePage !== dialog._promptBox) {
            print('GREF orca lock prompt dropped; raised again by the script');
            dialog._showPrompt();
        }
        // Without GDM's PAM conversation the prompt asks nothing. This
        // script sets the question, so its speech is not evidence of GDM's
        // own prompt flow.
        dialog._authPrompt.setMessage(null);
        dialog._authPrompt.setQuestion('Password');
        await Scripting.sleep(1500);
    });
    // Never Return: nothing can verify the text.
    await step('lock-type', async () => {
        for (const key of [Clutter.KEY_t, Clutter.KEY_u, Clutter.KEY_n, Clutter.KEY_a,
            Clutter.KEY_s, Clutter.KEY_p, Clutter.KEY_e, Clutter.KEY_a, Clutter.KEY_k])
            await chord([key]);
    });
    await step('lock-leave', async () => {
        keepPrompt = false;
        await chord([Clutter.KEY_Escape]);
        if (dialog._activePage !== dialog._clock)
            throw new Error('Escape left the unlock prompt up');
    });

    if (keyringError)
        throw keyringError;
    if (mouseError)
        throw mouseError;
    print('GREF orca done');
}
