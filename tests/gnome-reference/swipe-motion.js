// GNOME 51 three-finger touchpad swipe reference for Tuna Desktop's P-IN-02 gate.
// Run as: gnome-shell --headless --virtual-monitor 1280x800 --automation-script swipe-motion.js
// (scripts/tuna-gnome-reference --swipe-motion). Writes
// OUT/swipe-motion.json and OUT/swipe-<case>-*.png.
//
// THE INPUT IS SYNTHETIC. Small duck-typed event objects are handed straight to
// TouchpadSwipeGesture._handleEvent of GNOME's own swipe trackers. No libinput,
// Mutter input code or physical touchpad is involved, so this measures GNOME's
// recogniser, tracker and drawing for a known finger path, not a device. Each
// event goes only to the tracker under test, not to the stage's other ones.
//
// workspace-swipe.js records workspace swipes made with Super + two-finger
// scroll, which never reach TouchpadSwipeGesture. This capture adds that
// class's 16-unit threshold and natural scrolling, and the overview's swipe.
//
// Events carry fixed timestamps, so the release velocity does not depend on
// how long a screenshot takes. Travel before the threshold is dropped, but the
// event that crosses it also counts as an update with its own full delta.
//
// Sources relied on, gnome-shell tag 51.0 (js/ui/):
//   swipeTracker.js:12-35: 300 units per step vertically, 400 horizontally,
//     the 16-unit threshold and three fingers.
//   swipeTracker.js:52-85: velocity is the travel of the last 150 ms.
//   swipeTracker.js:120-204: _handleEvent, the event methods it calls, the
//     threshold and natural scrolling.
//   swipeTracker.js:409-413,601-687: _touchpadGesture, and the 'end' signal's
//     duration and endProgress.
//   overview.js:226-239,355-395: Main.overview._swipeTracker and its handlers.
//   overviewControls.js:757-796: the state adjustment follows the swipe.
//   workspaceAnimation.js:275-300,374-389,509-576: baseDistance, progress, the
//     controller's _swipeTracker and its handlers.
//   windowManager.js:934: Main.wm._workspaceAnimation.
import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Shell from 'gi://Shell';
import * as Config from 'resource:///org/gnome/shell/misc/config.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as Scripting from 'resource:///org/gnome/shell/ui/scripting.js';

Gio._promisify(Shell.Screenshot.prototype, 'screenshot');

const OUT = GLib.getenv('GREF_OUT') ?? '/out';
const INPUT = 'synthetic events passed to GNOME\'s TouchpadSwipeGesture._handleEvent; not libinput, not a physical touchpad';
const FINGERS = 3;
const NATURAL_SCROLL = true;
// The swipe's first timestamp; the recorded times count from it.
const EPOCH_MS = 1000;
const RELEASE_AFTER_MS = 16;
// Finger movements along the axis, one per interval: up (dy < 0) opens the
// overview and left (dx < 0) goes to the next workspace under natural
// scrolling. `holds` are the movements after which the fingers rest for a
// screenshot; the synthetic clock does not advance meanwhile. The slow cases
// stay under the tracker's 0.6 units/ms and short of half way.
// scripts/tuna-swipe-motion-reference expects these names.
const CASES = [
    {name: 'overview-return', axis: 'vertical', interval_ms: 100,
        deltas: [-8, -12, -24, -24, -30, -30], holds: [3, 5]},
    {name: 'overview-flick', axis: 'vertical', interval_ms: 16,
        deltas: [-20, -30, -30, -30], holds: []},
    {name: 'workspace-return', axis: 'horizontal', interval_ms: 100,
        deltas: [-8, -12, -34, -34, -40, -40], holds: [3, 5]},
    {name: 'workspace-flick', axis: 'horizontal', interval_ms: 16,
        deltas: [-20, -40, -40, -40], holds: []},
];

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

async function waitFor(what, condition) {
    for (let i = 0; i < 100; i++) {
        if (condition())
            return;
        await Scripting.sleep(50);
    }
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
    const command = `${GLib.get_tmp_dir()}/gref-swipe-motion-command-${index}.json`;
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

// Every case starts on the desktop of workspace 0, a window on each of 0 and 1.
async function startOnDesktop() {
    Main.overview.hide();
    await waitFor('the overview to close', () => !Main.overview.visible && !Main.overview.animationInProgress);
    const wm = global.workspace_manager;
    wm.get_workspace_by_index(0).activate(global.get_current_time());
    await Scripting.sleep(1500);
    const windows = lifecycleWindows().map(w => w.get_workspace().index()).sort();
    if (wm.get_active_workspace_index() !== 0 || windows.join() !== '0,1')
        throw new Error(`fixture wrong (active ${wm.get_active_workspace_index()}, windows on ${windows.join()})`);
}

// ---- Swipe -----------------------------------------------------------------
const overviewState = () => Main.overview._overview.controls._stateAdjustment;
const workspaces = () => Main.wm._workspaceAnimation;

// Per axis: the tracker, what is drawn, and whether the release has finished.
const AXES = {
    vertical: {
        tracker: () => Main.overview._swipeTracker,
        drawn: () => ({progress: overviewState().value}),
        finished: () => !overviewState().get_transition('value') && !Main.overview.animationInProgress,
    },
    horizontal: {
        tracker: () => workspaces()._swipeTracker,
        drawn: () => {
            const group = workspaces()._switchData.monitors[0];
            return {progress: group.progress, container_x: group._container.x};
        },
        finished: () => workspaces()._switchData === null,
    },
};

// What TouchpadSwipeGesture._handleEvent reads from a Clutter.Event.
function touchpadSwipe({phase, t_ms: t, dx, dy}) {
    const monitor = Main.layoutManager.primaryMonitor;
    const x = monitor.x + Math.floor(monitor.width / 2);
    const y = monitor.y + Math.floor(monitor.height / 2);
    return {
        type: () => Clutter.EventType.TOUCHPAD_SWIPE,
        get_gesture_phase: () => Clutter.TouchpadGesturePhase[phase],
        get_touchpad_gesture_finger_count: () => FINGERS,
        get_time: () => EPOCH_MS + t,
        get_coords: () => [x, y],
        get_gesture_motion_delta_unaccelerated: () => [dx, dy],
    };
}

// Fills `record` as it goes, so a failure leaves what was measured.
async function recordCase({name, axis, interval_ms: interval, deltas, holds}, record) {
    const {tracker: getTracker, drawn, finished} = AXES[axis];
    const tracker = getTracker();
    let latest = null;
    let release = null;
    // Connected after the shell's own handlers, so these run once it has drawn
    // the update or started the release.
    const handlers = [
        tracker.connect('update', (_tracker, value) => {
            latest = value;
        }),
        tracker.connect('end', (_tracker, duration, endProgress) => {
            release = {duration_ms: duration, end_progress: endProgress};
        }),
    ];
    const send = event => {
        record.events.push(event);
        tracker._touchpadGesture._handleEvent(global.stage, touchpadSwipe(event));
    };

    Object.assign(record, {name, axis, events: [], held: []});
    try {
        send({phase: 'BEGIN', t_ms: 0, dx: 0, dy: 0});
        let time = 0;
        for (const [i, delta] of deltas.entries()) {
            time += interval;
            send({
                phase: 'UPDATE', t_ms: time,
                dx: axis === 'horizontal' ? delta : 0, dy: axis === 'vertical' ? delta : 0,
            });
            if (latest !== null && !record.initial) {
                record.initial = {progress: tracker._initialProgress};
                if (axis === 'horizontal')
                    record.base_distance = workspaces()._switchData.monitors[0].baseDistance;
            }
            if (!holds.includes(i))
                continue;
            if (latest === null)
                throw new Error(`${name}: GNOME did not take the swipe`);
            const png = await screenshot(`swipe-${name}-held-${record.held.length}`);
            record.held.push({t_ms: time, ...drawn(), tracker_progress: latest, png});
        }
        send({phase: 'END', t_ms: time + RELEASE_AFTER_MS, dx: 0, dy: 0});
        if (!release)
            throw new Error(`${name}: GNOME did not end the swipe`);
        record.release = release;
        // GNOME destroys the workspace strip when the release finishes, so
        // its last drawn position is read as its transition completes.
        const strip = axis === 'horizontal' ? workspaces()._switchData?.monitors[0] : null;
        let last = null;
        strip?.connect('notify::progress', () => {
            last = {progress: strip.progress, container_x: strip._container.x};
        });
        await waitFor(`${name}: the release to finish`, finished);
        record.settled = axis === 'horizontal' ? last ?? {} : drawn();
    } finally {
        handlers.forEach(id => tracker.disconnect(id));
    }
    await Scripting.sleep(500);
    Object.assign(record.settled, {
        overview_visible: Main.overview.visible,
        active_workspace: global.workspace_manager.get_active_workspace_index(),
        png: await screenshot(`swipe-${name}-settled`),
    });
}

export async function run() {
    let stage = null;
    const enter = name => {
        stage = name;
        progress(`GREF swipe motion stage ${name}`);
    };
    const reference = {
        gnome_shell: Config.PACKAGE_VERSION,
        monitor: GLib.getenv('GREF_SIZE') ?? '1280x800',
        input: INPUT,
        fingers: FINGERS,
        natural_scroll: null,
        dynamic_workspaces: null,
        workspaces_only_on_primary: null,
        cases: [],
    };
    const save = () => GLib.file_set_contents(`${OUT}/swipe-motion.json`, JSON.stringify(reference, null, 1));
    try {
        enter('fixture');
        await Scripting.disableHelperAutoExit();
        // GNOME opens the overview at startup.
        Main.overview.hide();
        await Scripting.sleep(2000);
        const mutter = new Gio.Settings({schema_id: 'org.gnome.mutter'});
        mutter.set_boolean('dynamic-workspaces', true);
        mutter.set_boolean('workspaces-only-on-primary', true);
        reference.dynamic_workspaces = mutter.get_boolean('dynamic-workspaces');
        reference.workspaces_only_on_primary = mutter.get_boolean('workspaces-only-on-primary');
        new Gio.Settings({schema_id: 'org.gnome.desktop.peripherals.touchpad'})
            .set_boolean('natural-scroll', NATURAL_SCROLL);
        await Scripting.sleep(1000);
        // As the trackers themselves read it.
        const natural = Object.values(AXES).map(({tracker}) =>
            tracker()._touchpadGesture._touchpadSettings.get_boolean('natural-scroll'));
        if (natural.some(value => value !== NATURAL_SCROLL))
            throw new Error(`the trackers read natural-scroll as ${natural.join()}`);
        reference.natural_scroll = NATURAL_SCROLL;

        await mapClient(0);
        const second = await mapClient(1);
        second.change_workspace_by_index(1, false);
        await Scripting.sleep(500);

        for (const spec of CASES) {
            enter(spec.name);
            await startOnDesktop();
            const record = {};
            reference.cases.push(record);
            await recordCase(spec, record);
        }
        save();
        print('GREF swipe motion done');
    } catch (error) {
        reference.error = String(error?.message ?? error);
        reference.stage = stage;
        printerr(`GREF swipe motion error: ${reference.error}`);
        printerr(error?.stack ?? new Error(reference.error).stack);
        save();
        throw error;
    } finally {
        for (const client of clients) {
            if (!client.get_if_exited())
                client.force_exit();
        }
    }
}
