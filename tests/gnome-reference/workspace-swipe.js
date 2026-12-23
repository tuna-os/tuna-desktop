// GNOME 51 finger-following workspace-swipe reference for Tuna Desktop's P-AN-05 gate.
// Run as: gnome-shell --headless --virtual-monitor 1280x800 --automation-script workspace-swipe.js
// (scripts/tuna-gnome-reference --workspace-swipe). Writes
// OUT/workspace-swipe.json and OUT/workspace-swipe-<name>-*.png.
//
// Three swipes from workspace 0: a slow drag past half way, a slow drag short
// of it, and a flick. After each finger movement the strip's position and a
// frame are recorded with the fingers still down. The release's transition is
// paused as GNOME starts it and seeked to fixed fractions of its duration.
//
// The input is Super + two-finger scroll from a virtual pointer. GNOME's
// SwipeTracker handles it with the same functions as a three-finger swipe:
// _beginTouchpadGesture, _updateTouchpadGesture and _endTouchpadGesture, over
// the same 400 px base distance. Clutter's virtual devices have no touchpad
// swipe, so TouchpadSwipeGesture's own 16 px start threshold and natural
// scrolling are not exercised. Every event carries its own timestamp, so the
// release velocity does not depend on how long a frame takes to record.
//
// Sources relied on, gnome-shell tag 51.0 (js/ui/):
//   swipeTracker.js:52-85: velocity is the travel of the last 150 ms.
//   swipeTracker.js:211-305: ScrollGesture takes smooth FINGER scrolls with
//     the scroll modifiers held, multiplies them by 10, and ends on a zero
//     delta.
//   swipeTracker.js:409-420,509-598: both gestures share the handlers above.
//   swipeTracker.js:601-658: where the release ends and how long it takes.
//   workspaceAnimation.js:275-300: baseDistance and progress of MonitorGroup.
//   workspaceAnimation.js:374-389: the tracker, and Super as its modifier.
//   workspaceAnimation.js:509-576: begin, update and end of a swipe.
//   windowManager.js:934: Main.wm._workspaceAnimation.
//   overview.js:539-577: hide() does nothing when the overview is not meant to
//     be shown, and starts no animation while another one is running.
// mutter tag 51.0:
//   src/backends/native/meta-seat-impl.c:1165-1192: a scroll delta is the
//     pointer distance / 10, so SCROLL_MULTIPLIER gives the distance back.
//   src/backends/native/meta-virtual-input-device-native.c:750-783: the
//     caller's timestamp is kept.
//   src/core/keybindings.c:1698-1705: a scroll while Super is held keeps its
//     release from opening the overview.
import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Shell from 'gi://Shell';
import * as Config from 'resource:///org/gnome/shell/misc/config.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as Scripting from 'resource:///org/gnome/shell/ui/scripting.js';

Gio._promisify(Shell.Screenshot.prototype, 'screenshot');

const OUT = GLib.getenv('GREF_OUT') ?? '/out';
const FRACTIONS = [0, 0.25, 0.5, 0.75, 1];
// Finger movements in touchpad px towards the next workspace, one per
// interval. scripts/tuna-workspace-motion-reference expects these names.
const SWIPES = [
    {name: 'drag-next', interval_ms: 100, deltas: [40, 40, 40, 40, 40, 40]},
    {name: 'drag-back', interval_ms: 100, deltas: [30, 30, 30, 30]},
    {name: 'flick-next', interval_ms: 16, deltas: [40, 40, 40, 40]},
];
const RELEASE_AFTER_MS = 16;
// CLUTTER_SCROLL_FINISHED_HORIZONTAL | CLUTTER_SCROLL_FINISHED_VERTICAL
const FINISHED = 3;
const MODES = Object.fromEntries(Object.entries(Clutter.AnimationMode)
    .filter(([k, v]) => typeof v === 'number' && k === k.toUpperCase())
    .map(([k, v]) => [v, k]));

async function paintTwice() {
    for (let i = 0; i < 2; i++) {
        await new Promise(resolve => {
            const id = global.stage.connect('after-paint', () => {
                global.stage.disconnect(id);
                resolve();
            });
            global.stage.queue_redraw();
        });
    }
}

async function screenshot(name) {
    await paintTwice();
    const file = Gio.File.new_for_path(`${OUT}/${name}.png`);
    const stream = file.replace(null, false, Gio.FileCreateFlags.NONE, null);
    await new Shell.Screenshot().screenshot(false, stream);
    stream.close(null);
    return `${name}.png`;
}

async function comesTrue(condition) {
    for (let i = 0; i < 100; i++) {
        if (condition())
            return true;
        await Scripting.sleep(50);
    }
    return false;
}

async function waitFor(what, condition) {
    if (!await comesTrue(condition))
        throw new Error(`timed out waiting for ${what}`);
}

// Progress goes to stderr too: stdout may still be buffered when the session
// is killed, and the failure summary reads these lines from the log.
function progress(line) {
    print(line);
    printerr(line);
}

// ---- Fixture ---------------------------------------------------------------
const clients = [];
const lifecycleWindows = () => global.get_window_actors().map(a => a.meta_window)
    .filter(w => w.get_title()?.startsWith('Lifecycle'));

async function mapClient(index) {
    const command = `${GLib.get_tmp_dir()}/gref-swipe-command-${index}.json`;
    GLib.file_set_contents(command, JSON.stringify({action: 'none', generation: 0}));
    const launcher = new Gio.SubprocessLauncher({flags: Gio.SubprocessFlags.NONE});
    launcher.setenv('TUNA_LIFECYCLE_COMMAND', command, true);
    launcher.setenv('GDK_BACKEND', 'wayland', true);
    const before = lifecycleWindows();
    clients.push(launcher.spawnv(['/usr/bin/python3', '/proof-lib/tuna-window-lifecycle-client.py']));
    // A client can take longer than waitFor() allows on a cold runner.
    for (let i = 0; i < 200; i++) {
        const added = lifecycleWindows().find(w => !before.includes(w));
        if (added)
            return added;
        await Scripting.sleep(100);
    }
    throw new Error(`client window ${index} did not map`);
}

const overviewState = () => `overview_visible=${Main.overview.visible} ` +
    `visibleTarget=${Main.overview.visibleTarget} animationInProgress=${Main.overview.animationInProgress}`;

function reportFixture(where) {
    const wm = global.workspace_manager;
    const windows = lifecycleWindows().map(w => w.get_workspace()?.index() ?? 'none');
    progress(`GREF workspace swipe fixture: at=${where} active=${wm.get_active_workspace_index()} n_workspaces=${wm.n_workspaces} window_workspaces=${windows.join(',')} ${overviewState()}`);
}

// One hide() is no proof of a closed overview, so check, and retry.
async function closeOverview(where) {
    const closed = () => !Main.overview.visible && !Main.overview.animationInProgress;
    await comesTrue(() => !Main.overview.animationInProgress);
    for (let i = 0; i < 3 && !closed(); i++) {
        Main.overview.hide();
        await comesTrue(closed);
    }
    if (!closed())
        throw new Error(`${where}: the overview did not close (${overviewState()})`);
}

async function startOnFirstWorkspace(where) {
    const wm = global.workspace_manager;
    wm.get_workspace_by_index(0).activate(global.get_current_time());
    await Scripting.sleep(1500);
    // Before closing, so the line shows an overview opened since the last one.
    reportFixture(where);
    await closeOverview(where);
    const windows = lifecycleWindows().map(w => w.get_workspace().index()).sort();
    if (wm.get_active_workspace_index() !== 0 || windows.join() !== '0,1')
        throw new Error(`fixture wrong (active ${wm.get_active_workspace_index()}, windows on ${windows.join()})`);
    if (Main.overview.visible)
        throw new Error('the overview is open, so GNOME would not swipe the desktop');
}

// ---- Swipe -----------------------------------------------------------------
async function recordSwipe({name, interval_ms: interval, deltas}, pointer, keyboard) {
    const controller = Main.wm._workspaceAnimation;
    const tracker = controller._swipeTracker;
    const position = group => ({progress: group.progress, container_x: group._container.x});
    const updates = [];
    let release = null;
    // Connected after the controller's own handlers, so these run once it has
    // moved the strip or started the release.
    const handlers = [
        tracker.connect('update', (_tracker, value) => updates.push(value)),
        tracker.connect('end', (_tracker, duration, endProgress) => {
            const transition = controller._switchData?.monitors[0].get_transition('progress') ?? null;
            transition?.pause();
            release = {transition, duration, endProgress};
        }),
    ];
    const beginMs = Math.floor(GLib.get_monotonic_time() / 1000);
    const scroll = (ms, dx, finish) => pointer.notify_scroll_continuous(
        ms * 1000, dx, 0, Clutter.ScrollSource.FINGER, finish);
    const record = {name, begin_ms: beginMs, updates: []};

    keyboard.notify_keyval(GLib.get_monotonic_time(), Clutter.KEY_Super_L, Clutter.KeyState.PRESSED);
    try {
        await Scripting.sleep(100);
        let time = beginMs;
        for (const [i, delta] of deltas.entries()) {
            time = beginMs + i * interval;
            scroll(time, delta, 0);
            await waitFor(`${name}: movement ${i}`, () => updates.length > i);
            const group = controller._switchData.monitors[0];
            if (i === 0) {
                record.base_distance = group.baseDistance;
                record.snap_points = group.getSnapPoints();
                record.initial_progress = tracker._initialProgress;
            }
            const png = await screenshot(`workspace-swipe-${name}-held-${i}`);
            // The tracker's own progress: the group's is rounded to a pixel.
            record.updates.push({time_ms: time, delta, ...position(group), progress: updates[i], png});
        }

        record.end_ms = time + RELEASE_AFTER_MS;
        scroll(record.end_ms, 0, FINISHED);
        await waitFor(`${name}: the release`, () => release !== null);
        const {transition, duration, endProgress} = release;
        if (!transition)
            throw new Error(`${name}: GNOME started no transition on release`);
        const length = transition.get_duration();
        record.release = {
            end_progress: endProgress, tracker_duration_ms: duration, duration_ms: length,
            mode: MODES[transition.get_progress_mode()] ?? transition.get_progress_mode(),
            samples: [],
        };
        const group = controller._switchData.monitors[0];
        for (const [i, fraction] of FRACTIONS.entries()) {
            const at = Math.round(length * fraction);
            transition.advance(at);
            transition.emit('new-frame', at);
            const png = await screenshot(`workspace-swipe-${name}-release-${i}`);
            record.release.samples.push({fraction, t_ms: at, ...position(group), png});
        }
        transition.start();
        await waitFor(`${name}: the swipe to finish`, () => controller._switchData === null);
    } finally {
        keyboard.notify_keyval(GLib.get_monotonic_time(), Clutter.KEY_Super_L, Clutter.KeyState.RELEASED);
        handlers.forEach(id => tracker.disconnect(id));
    }
    await Scripting.sleep(500);
    record.settled = {
        active: global.workspace_manager.get_active_workspace_index(),
        png: await screenshot(`workspace-swipe-${name}-settled`),
    };
    return record;
}

export async function run() {
    let stage = null;
    const enter = name => {
        stage = name;
        progress(`GREF workspace swipe stage ${name}`);
    };
    const reference = {
        gnome_shell: Config.PACKAGE_VERSION,
        monitor: GLib.getenv('GREF_SIZE') ?? '1280x800',
        dynamic_workspaces: null,
        workspaces_only_on_primary: null,
        swipes: [],
    };
    const overviewHandlers = [];
    const save = () => GLib.file_set_contents(`${OUT}/workspace-swipe.json`, JSON.stringify(reference, null, 1));
    try {
        enter('fixture');
        await Scripting.disableHelperAutoExit();
        overviewHandlers.push(
            Main.overview.connect('showing', () => {
                const stack = new Error().stack.trim().replace(/\s*\n\s*/g, ' <- ');
                progress(`GREF overview showing stage=${stage} stack=${stack}`);
            }),
            Main.overview.connect('hidden', () => progress(`GREF overview hidden stage=${stage}`)));
        // Whatever adding and moving the devices sets off happens before the
        // overview is closed.
        new Gio.Settings({schema_id: 'org.gnome.desktop.interface'}).set_boolean('enable-hot-corners', false);
        const seat = global.stage.context.get_backend().get_default_seat();
        const keyboard = seat.create_virtual_device(Clutter.InputDeviceType.KEYBOARD_DEVICE);
        const pointer = seat.create_virtual_device(Clutter.InputDeviceType.POINTER_DEVICE);
        // Over the desktop, away from the panel's own scroll handling.
        pointer.notify_absolute_motion(GLib.get_monotonic_time(), 640, 400);
        await Scripting.sleep(500);
        // GNOME opens the overview at startup; its tracker is disabled there.
        await closeOverview('fixture');
        reportFixture('first-close');
        await Scripting.sleep(2000);
        const settings = new Gio.Settings({schema_id: 'org.gnome.mutter'});
        settings.set_boolean('dynamic-workspaces', true);
        settings.set_boolean('workspaces-only-on-primary', true);
        reference.dynamic_workspaces = settings.get_boolean('dynamic-workspaces');
        reference.workspaces_only_on_primary = settings.get_boolean('workspaces-only-on-primary');
        await Scripting.sleep(1000);

        await mapClient(0);
        reportFixture('client-0');
        const second = await mapClient(1);
        reportFixture('client-1');
        second.change_workspace_by_index(1, false);
        await Scripting.sleep(500);
        reportFixture('second-moved');

        for (const swipe of SWIPES) {
            enter(swipe.name);
            await startOnFirstWorkspace(swipe.name);
            reference.swipes.push(await recordSwipe(swipe, pointer, keyboard));
        }
        save();
        print('GREF workspace swipe done');
    } catch (error) {
        reference.error = String(error?.message ?? error);
        reference.stage = stage;
        printerr(`GREF workspace swipe error: ${reference.error}`);
        printerr(error?.stack ?? new Error(reference.error).stack);
        save();
        throw error;
    } finally {
        overviewHandlers.forEach(id => Main.overview.disconnect(id));
        for (const client of clients) {
            if (!client.get_if_exited())
                client.force_exit();
        }
    }
}
