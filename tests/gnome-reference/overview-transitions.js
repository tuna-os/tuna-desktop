// GNOME 51 window picker <-> app grid and search reference for Tuna Desktop's
// P-AN-07 row.
// Run as: gnome-shell --headless --virtual-monitor 1280x800 --automation-script overview-transitions.js
// (scripts/tuna-gnome-reference --overview-transitions). Writes
// OUT/overview-transitions.json and OUT/overview-<direction>-<ms|settled>.png.
//
// The frozen-transition sampler of overview-motion.js: every ease() GNOME
// issues once a direction starts is paused at once and seeked to the same
// exact time before each screenshot. Unlike there, a transition is seeked to
// the sample time minus its own delay (and minus the sample at which GNOME
// issued it, for one that starts while sampling), so a delayed fade is still
// at its start until its delay is over.
//
// search-show is not the first search of the session. GNOME creates the search
// controller hidden but opaque, so that search shows its results without a
// fade; only clearing it leaves the opacity at 0, from where every later search
// fades in. One unsampled search and clear come first for that reason.
//
// search-show-app-grid and search-clear-app-grid are those two searches started
// from Show Apps (state 2). search-clear runs on the window picker, where the
// app display is hidden, so it cannot measure the app grid fading back in as a
// search is cleared; search-clear-app-grid does. Both run with no window open.
//
// The first six directions run with no window open. The app grid is then shown
// and hidden again with a landscape and a portrait window on the active
// workspace (app-grid-show-windows, app-grid-hide-windows), sampling each
// preview's window too, with the pointer off the previews so none is hovered.
//
// Last, a third window is opened on the second workspace, the first staying
// active, and the grid is shown and hidden once more (app-grid-show-neighbour,
// app-grid-hide-neighbour), also sampling the second workspace's card and its
// window preview.
//
// After the window picker is back and before the windows open, a held
// three-finger touchpad swipe up from the window picker towards the app grid is
// recorded (app_grid_swipe, "app-grid-swipe-return"). THE INPUT IS SYNTHETIC, as
// in swipe-motion.js: duck-typed events handed to Main.overview._swipeTracker's
// TouchpadSwipeGesture._handleEvent, with fixed timestamps, so it measures
// GNOME's recogniser, tracker and drawing, not libinput or a touchpad. The
// fingers rest at two states (about 1.2 and 1.4) for a frame each, then lift
// and the release settles back on the window picker (state 1). Its held,
// release and settled records also measure the search entry and the dash. The
// release's transitions are frozen as END is sent, and seeked and recorded
// like a direction's.
//
// Sources relied on, gnome-shell tag 51.0 (js/ui/):
//   swipeTracker.js:120-204,409-413,601-687: _handleEvent, _touchpadGesture and
//     the tracker's 'update' and 'end' signals.
//   overview.js:226-239,355-395 and overviewControls.js:757-796: the overview's
//     swipe tracker and the state adjustment that follows it.
//   overviewControls.js:_onShowAppsButtonToggled: the Show Apps button eases
//     the state adjustment between 1 (window picker) and 2 (app grid).
//   overviewControls.js:_onSearchChanged: search fades the workspaces, the app
//     display, the thumbnails and the search controller.
//   overviewControls.js:156-182,337-340,385-392: the controls layout places the
//     dash and the search entry's parent bin, whose place and opacity the
//     entry's transformed rectangle and paint_opacity include. Neither is
//     moved or faded between states 1 and 2.
//   overview.js:657-659 and 119-121: Main.overview.searchEntry and .dash.
//   searchController.js: SearchController is created with visible: false and no
//     opacity.
//   workspacesView.js: WorkspacesDisplay._workspacesViews, one per monitor, and
//     WorkspacesView._workspaces, one per workspace; _updateVisibility shows
//     the neighbours of the active one in the window picker.
//   workspace.js: Workspace holds its WorkspaceBackground (the card) and the
//     container of its WindowPreviews.
//   search.js:_updateSearchProgress: _scrollView shows once there are results.
//   windowPreview.js: WindowPreview.metaWindow, and window_container, the
//     window without the hover chrome.
import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Shell from 'gi://Shell';
import St from 'gi://St';
import * as Config from 'resource:///org/gnome/shell/misc/config.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as Scripting from 'resource:///org/gnome/shell/ui/scripting.js';

Gio._promisify(Shell.Screenshot.prototype, 'screenshot');

const OUT = GLib.getenv('GREF_OUT') ?? '/out';
// Finds GNOME Calculator, which the reference image installs.
const QUERY = 'calc';
// scripts/tuna-overview-transitions-reference expects these times and names.
const GRID_TIMES = [0, 50, 100, 150, 200, 250, 300, 400, 500];
const SEARCH_TIMES = [0, 50, 100, 150, 200, 250];
// The held swipe's release, which lasts at most 400 ms (swipeTracker.js).
const RELEASE_TIMES = [0, 50, 100, 150, 200, 250, 300, 350, 400];
// Over the wallpaper: no workspace card, thumbnail, dash or hot corner.
const AWAY = [20, 700];
// The held swipe: three fingers moving up (dy < 0 under natural scrolling), one
// movement per interval, resting after the movements in `holds`. The slow
// swipe stays under the tracker's 0.6 units/ms and short of half way.
// scripts/tuna-overview-transitions-reference expects these figures.
const SWIPE = {
    name: 'app-grid-swipe-return', fingers: 3, natural_scroll: true,
    interval_ms: 100, deltas: [-8, -12, -24, -24, -30, -30], holds: [3, 5],
    release_after_ms: 16,
};
// The swipe's first timestamp; the recorded times count from it.
const EPOCH_MS = 1000;
const SWIPE_INPUT = 'synthetic events passed to GNOME\'s TouchpadSwipeGesture._handleEvent; not libinput, not a physical touchpad';
// Frame sizes of the windowed directions' two windows, and of the one on the
// second workspace.
const WINDOW_SIZES = [[640, 360], [360, 560]];
const NEIGHBOUR_SIZE = [480, 320];
const EASE_PARAMS = new Set(['duration', 'mode', 'delay', 'repeatCount',
    'autoReverse', 'animationRequired', 'onComplete', 'onStopped']);
const MODES = Object.fromEntries(Object.entries(Clutter.AnimationMode)
    .filter(([k, v]) => typeof v === 'number' && k === k.toUpperCase())
    .map(([k, v]) => [v, k]));

// ---- Frozen-transition sampler -------------------------------------------
let armed = null;

function hold(target, names) {
    for (const name of names) {
        const transition = target.get_transition(name);
        if (!transition || armed.held.some(h => h.transition === transition))
            continue;
        transition.pause(); // also cancels a delay that is still running
        armed.held.push({
            target, name, transition,
            since: armed.ms,
            duration: transition.get_duration(),
            delay: transition.get_delay(),
            mode: String(MODES[transition.get_progress_mode()] ?? transition.get_progress_mode()),
        });
    }
}

const ease = Clutter.Actor.prototype.ease;
Clutter.Actor.prototype.ease = function (props) {
    // GNOME's ease() may change the object it is given.
    const names = Object.keys(props).filter(k => !EASE_PARAMS.has(k)).map(k => k.replaceAll('_', '-'));
    const result = ease.call(this, props);
    if (armed)
        hold(this, names);
    return result;
};
const easeProperty = Clutter.Actor.prototype.ease_property;
Clutter.Actor.prototype.ease_property = function (name, target, params) {
    const result = easeProperty.call(this, name, target, params);
    if (armed)
        hold(this, [name]);
    return result;
};
const adjustmentEase = St.Adjustment.prototype.ease;
St.Adjustment.prototype.ease = function (value, params) {
    const result = adjustmentEase.call(this, value, params);
    if (armed)
        hold(this, ['value']);
    return result;
};

// Whether GNOME still runs the transition: a later ease() replaces it.
const attached = h => h.target.get_transition(h.name) === h.transition;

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

async function seek(ms) {
    armed.ms = ms;
    for (const h of armed.held.filter(attached)) {
        const at = Math.min(Math.max(ms - h.since - h.delay, 0), h.duration);
        h.transition.advance(at);
        h.transition.emit('new-frame', at);
    }
    await paintTwice();
}

async function release() {
    const held = armed.held.filter(attached);
    armed = null;
    for (const h of held)
        h.transition.start();
    await Scripting.sleep(1500);
}

const transitionRecords = held => held.map(h => ({
    target: h.target.constructor.$gtype.name, property: h.name,
    duration_ms: h.duration, mode: h.mode, delay_ms: h.delay,
    // The sample at which GNOME issued it; 0 with the direction itself.
    since_ms: h.since,
}));

// ---- Records ---------------------------------------------------------------
const controls = () => Main.overview._overview.controls;

function find(actor, test) {
    if (!actor || test(actor))
        return actor ?? null;
    for (const child of actor.get_children()) {
        const found = find(child, test);
        if (found)
            return found;
    }
    return null;
}

function workspaceAt(index) {
    const view = controls()._workspacesDisplay?._workspacesViews?.[Main.layoutManager.primaryIndex];
    return view?._workspaces?.[index];
}

const activeWorkspace = () => workspaceAt(global.workspace_manager.get_active_workspace_index());
const neighbourWorkspace = () => workspaceAt(global.workspace_manager.get_active_workspace_index() + 1);

const cardOf = workspace => find(workspace,
    a => a instanceof St.Widget && a.has_style_class_name('workspace-background'));

function findPreviews(actor, found = []) {
    if (!actor)
        return found;
    if (actor.constructor.$gtype.name.includes('WindowPreview'))
        found.push(actor);
    for (const child of actor.get_children())
        findPreviews(child, found);
    return found;
}

// opacity is the actor's own; paint_opacity includes its ancestors', where
// GNOME fades the workspaces. Null for an actor that does not exist.
function measure(actor) {
    if (!actor)
        return null;
    return {
        visible: actor.visible,
        opacity: actor.opacity,
        paint_opacity: actor.get_paint_opacity(),
        rect: [...actor.get_transformed_position(), ...actor.get_transformed_size()],
    };
}

const record = () => ({
    state: controls()._stateAdjustment?.value ?? null,
    card: measure(cardOf(activeWorkspace())),
    app_display: measure(controls()._appDisplay),
    thumbnails: measure(controls()._thumbnailsBox),
    // The search controller is what GNOME fades; the results fill it.
    search_results: measure(controls()._searchController),
});

// The held swipe's record.
const swipeRecord = () => ({
    ...record(),
    search_entry: measure(Main.overview.searchEntry),
    dash: measure(Main.overview.dash),
});

// Each window's preview on a workspace, in a stable order.
const previews = (workspace = activeWorkspace()) => findPreviews(workspace)
    .map(p => ({id: p.metaWindow.get_stable_sequence(), ...measure(p.window_container)}))
    .sort((a, b) => a.id - b.id);

async function screenshot(name) {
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

// ---- Directions --------------------------------------------------------------
const showApps = checked => () => {
    Main.overview.dash.showAppsButton.checked = checked;
};
const showSearch = () => {
    Main.overview.searchEntry.grab_key_focus();
    Main.overview.searchEntry.set_text(QUERY);
};
const clearSearch = () => Main.overview.searchEntry.set_text('');
// GNOME starts searching 150 ms after the text changes.
const searchResults = () => waitFor(`results for ${QUERY}`,
    () => controls()._searchController._searchResults._scrollView.visible);
// Shows the app grid and waits for it to settle, unsampled.
async function appGrid() {
    showApps(true)();
    await waitFor('the app grid', () => controls()._stateAdjustment.value === 2 &&
        !controls()._stateAdjustment.get_transition('value'));
    await Scripting.sleep(1500);
}
// Back on the window picker, unsampled.
async function windowPicker() {
    showApps(false)();
    await waitFor('the window picker', () => controls()._stateAdjustment.value === 1 &&
        !controls()._stateAdjustment.get_transition('value'));
    await Scripting.sleep(1500);
}
const DIRECTIONS = [
    {name: 'app-grid-show', times: GRID_TIMES, trigger: showApps(true)},
    {name: 'app-grid-hide', times: GRID_TIMES, trigger: showApps(false)},
    {
        name: 'search-show', times: SEARCH_TIMES, trigger: showSearch,
        // Every frame has the results, so none depends on how fast they came.
        ready: searchResults,
    },
    {name: 'search-clear', times: SEARCH_TIMES, trigger: clearSearch},
    {
        name: 'search-show-app-grid', times: SEARCH_TIMES, trigger: showSearch,
        prepare: appGrid, ready: searchResults,
    },
    {name: 'search-clear-app-grid', times: SEARCH_TIMES, trigger: clearSearch},
];

const WINDOW_DIRECTIONS = [
    {name: 'app-grid-show-windows', times: GRID_TIMES, trigger: showApps(true), windowed: true},
    {name: 'app-grid-hide-windows', times: GRID_TIMES, trigger: showApps(false), windowed: true},
];

const NEIGHBOUR_DIRECTIONS = [
    {name: 'app-grid-show-neighbour', times: GRID_TIMES, trigger: showApps(true), windowed: true, neighbouring: true},
    {name: 'app-grid-hide-neighbour', times: GRID_TIMES, trigger: showApps(false), windowed: true, neighbouring: true},
];

// ---- Held swipe ------------------------------------------------------------
// What TouchpadSwipeGesture._handleEvent reads from a Clutter.Event.
function touchpadSwipe({phase, t_ms: t, dx, dy}) {
    const monitor = Main.layoutManager.primaryMonitor;
    const x = monitor.x + Math.floor(monitor.width / 2);
    const y = monitor.y + Math.floor(monitor.height / 2);
    return {
        type: () => Clutter.EventType.TOUCHPAD_SWIPE,
        get_gesture_phase: () => Clutter.TouchpadGesturePhase[phase],
        get_touchpad_gesture_finger_count: () => SWIPE.fingers,
        get_time: () => EPOCH_MS + t,
        get_coords: () => [x, y],
        get_gesture_motion_delta_unaccelerated: () => [dx, dy],
    };
}

// A held swipe from the window picker, with the overview at rest in it. Fills
// `result` as it goes, so a failure leaves what was measured.
async function heldSwipe(result) {
    const {interval_ms: interval, deltas, holds} = SWIPE;
    const tracker = Main.overview._swipeTracker;
    new Gio.Settings({schema_id: 'org.gnome.desktop.peripherals.touchpad'})
        .set_boolean('natural-scroll', SWIPE.natural_scroll);
    await Scripting.sleep(1000);
    // As the tracker itself reads it.
    const natural = tracker._touchpadGesture._touchpadSettings.get_boolean('natural-scroll');
    if (natural !== SWIPE.natural_scroll)
        throw new Error(`the tracker reads natural-scroll as ${natural}`);
    Object.assign(result, {
        name: SWIPE.name, input: SWIPE_INPUT, fingers: SWIPE.fingers, natural_scroll: natural,
        events: [], held: [], release: null, settled: null,
    });

    let latest = null;
    let ended = null;
    // Connected after the shell's own handlers, so these run once it has drawn
    // the update or started the release.
    const handlers = [
        tracker.connect('update', (_tracker, value) => {
            latest = value;
        }),
        tracker.connect('end', (_tracker, duration, endProgress) => {
            ended = {duration_ms: duration, end_progress: endProgress};
        }),
    ];
    const send = event => {
        result.events.push(event);
        tracker._touchpadGesture._handleEvent(global.stage, touchpadSwipe(event));
    };
    try {
        send({phase: 'BEGIN', t_ms: 0, dx: 0, dy: 0});
        let time = 0;
        for (const [i, delta] of deltas.entries()) {
            time += interval;
            send({phase: 'UPDATE', t_ms: time, dx: 0, dy: delta});
            if (!holds.includes(i))
                continue;
            if (latest === null)
                throw new Error(`${SWIPE.name}: GNOME did not take the swipe`);
            await paintTwice();
            const png = await screenshot(`overview-app-grid-swipe-held-${result.held.length}`);
            result.held.push({t_ms: time, tracker_progress: latest, png, ...swipeRecord()});
        }
        armed = {held: [], ms: 0};
        send({phase: 'END', t_ms: time + SWIPE.release_after_ms, dx: 0, dy: 0});
        if (!ended)
            throw new Error(`${SWIPE.name}: GNOME did not end the swipe`);
        result.release = {...ended, transitions: [], samples: []};
        await waitFor(`${SWIPE.name}: a release transition`, () => armed.held.length > 0);
        await Scripting.sleep(150); // companions GNOME issues a moment later
        armed.held = armed.held.filter(attached);
        const {held} = armed;
        try {
            for (const ms of RELEASE_TIMES) {
                await seek(ms);
                const png = await screenshot(`overview-app-grid-swipe-release-${String(ms).padStart(4, '0')}`);
                result.release.samples.push({t_ms: ms, png, ...swipeRecord()});
            }
        } finally {
            result.release.transitions = transitionRecords(held);
        }
        await release();
        await waitFor(`${SWIPE.name}: the release to finish`, () =>
            controls()._stateAdjustment.value === 1 && !controls()._stateAdjustment.get_transition('value') &&
            !Main.overview.animationInProgress);
    } finally {
        handlers.forEach(id => tracker.disconnect(id));
    }
    await Scripting.sleep(500);
    await paintTwice();
    result.settled = {png: await screenshot('overview-app-grid-swipe-settled'), ...swipeRecord()};
}

// ---- Windowed fixture ------------------------------------------------------
const clients = [];
function spawnClient(index) {
    const command = `${GLib.get_tmp_dir()}/gref-transitions-command-${index}.json`;
    GLib.file_set_contents(command, JSON.stringify({action: 'none', generation: 0}));
    const launcher = new Gio.SubprocessLauncher({flags: Gio.SubprocessFlags.NONE});
    launcher.setenv('TUNA_LIFECYCLE_COMMAND', command, true);
    launcher.setenv('GDK_BACKEND', 'wayland', true);
    clients.push(launcher.spawnv(['/usr/bin/python3', '/proof-lib/tuna-window-lifecycle-client.py']));
}

const windows = () => global.get_window_actors().map(a => a.meta_window)
    .filter(w => w.get_title()?.startsWith('Lifecycle'));

// Opens one more window at the given frame size and returns it.
// `column` places it, 500 px a step from the left; by default after the others.
async function openWindow([width, height], column = windows().length) {
    const before = windows();
    spawnClient(before.length);
    await waitFor(`window ${before.length + 1}`, () => windows().length > before.length);
    await Scripting.sleep(500);
    const window = windows().find(w => !before.includes(w));
    // The client opens every window at one size.
    window.move_resize_frame(false, 40 + 500 * column, 80, width, height);
    await waitFor(`window ${before.length + 1} at ${width}x${height}`, () => {
        const frame = window.get_frame_rect();
        return frame.width === width && frame.height === height;
    });
    return window;
}

const openOverview = async () => {
    Main.overview.show();
    await waitFor('the overview to open', () => Main.overview.visible &&
        !Main.overview.animationInProgress && controls()._stateAdjustment.value === 1);
    await Scripting.sleep(1500);
};

// Two windows on the active workspace, in the window picker with their previews
// laid out and at rest; returns each window's identifier and frame.
async function windowFixture() {
    Main.overview.hide();
    await waitFor('the overview to close', () => !Main.overview.visible);
    const opened = [];
    for (const size of WINDOW_SIZES)
        opened.push(await openWindow(size));
    const pointer = global.stage.context.get_backend().get_default_seat()
        .create_virtual_device(Clutter.InputDeviceType.POINTER_DEVICE);
    pointer.notify_absolute_motion(GLib.get_monotonic_time(), ...AWAY);
    await Scripting.sleep(500);
    await openOverview();
    await settledPreviews(() => [previews()], [opened.length]);
    return opened.map(windowRecord);
}

const windowRecord = window => {
    const {x, y, width, height} = window.get_frame_rect();
    return {id: window.get_stable_sequence(), frame: [x, y, width, height]};
};

// Waits until the lists of previews have the given lengths and stop moving.
async function settledPreviews(lists, lengths) {
    let last = null;
    await waitFor('the previews to settle', () => {
        const found = lists();
        const now = JSON.stringify(found);
        const settled = now === last && found.every((list, i) => list.length === lengths[i]);
        last = now;
        return settled;
    });
}

// One more window, on the second workspace, beside the two of windowFixture()
// and with the first workspace still active; back in the window picker, where
// the pointer has not moved. Returns its identifier, frame and workspace.
async function neighbourFixture() {
    Main.overview.hide();
    await waitFor('the overview to close', () => !Main.overview.visible);
    // Alone on its workspace, so at the left: a third column is off the monitor.
    const window = await openWindow(NEIGHBOUR_SIZE, 0);
    window.change_workspace_by_index(1, false);
    await waitFor('the window on the second workspace', () => window.get_workspace().index() === 1);
    const active = global.workspace_manager.get_active_workspace_index();
    if (active !== 0)
        throw new Error(`workspace ${active} is active, not the first`);
    await Scripting.sleep(500);
    await openOverview();
    await settledPreviews(() => [previews(), previews(neighbourWorkspace())], [WINDOW_SIZES.length, 1]);
    return {...windowRecord(window), workspace: window.get_workspace().index()};
}

// The session's first search, which does not fade in (see above), unsampled.
async function firstSearch() {
    showSearch();
    await searchResults();
    clearSearch();
    const search = controls()._searchController;
    await waitFor('the first search to clear', () => !search.visible && search.opacity === 0);
    // Where GNOME leaves the focus once the overview is open.
    controls().grab_key_focus();
    await Scripting.sleep(1500);
}

// Fills `result` as it goes, so a failure leaves what was measured.
async function sample({name, times, trigger, prepare, ready, windowed, neighbouring}, result) {
    const neighbour = () => ({
        card: measure(cardOf(neighbourWorkspace())),
        previews: previews(neighbourWorkspace()),
    });
    const measured = () => ({
        ...record(),
        ...(windowed && {previews: previews()}),
        ...(neighbouring && {neighbour: neighbour()}),
    });
    Object.assign(result, {name, transitions: [], samples: [], settled: null});
    await prepare?.();
    armed = {held: [], ms: 0};
    trigger();
    await waitFor(`${name}: a transition`, () => armed.held.length > 0);
    await Scripting.sleep(150); // companions GNOME issues a moment later
    await ready?.();
    armed.held = armed.held.filter(attached);
    const {held} = armed;
    try {
        for (const ms of times) {
            await seek(ms);
            const png = await screenshot(`overview-${name}-${String(ms).padStart(4, '0')}`);
            result.samples.push({t_ms: ms, png, ...measured()});
        }
    } finally {
        result.transitions = transitionRecords(held);
    }
    await release();
    result.settled = {png: await screenshot(`overview-${name}-settled`), ...measured()};
}

export async function run() {
    let stage = null;
    const enter = name => {
        stage = name;
        // stdout may still be buffered when the session is killed.
        print(`GREF overview transitions stage ${name}`);
        printerr(`GREF overview transitions stage ${name}`);
    };
    const reference = {
        gnome_shell: Config.PACKAGE_VERSION,
        monitor: GLib.getenv('GREF_SIZE') ?? '1280x800',
        search_query: QUERY,
        directions: [],
        app_grid_swipe: {},
    };
    const save = () => GLib.file_set_contents(`${OUT}/overview-transitions.json`, JSON.stringify(reference, null, 1));
    try {
        enter('fixture');
        await Scripting.disableHelperAutoExit();
        // GNOME opens the overview at startup, with its own animation.
        Main.overview.hide();
        await Scripting.sleep(2000);
        await openOverview();
        await firstSearch();
        for (const direction of DIRECTIONS) {
            enter(direction.name);
            const result = {};
            reference.directions.push(result);
            await sample(direction, result);
        }
        enter('window picker');
        await windowPicker();
        enter(SWIPE.name);
        await heldSwipe(reference.app_grid_swipe);
        enter('window fixture');
        const fixtureWindows = await windowFixture();
        for (const direction of WINDOW_DIRECTIONS) {
            enter(direction.name);
            const result = {windows: fixtureWindows};
            reference.directions.push(result);
            await sample(direction, result);
        }
        enter('neighbour fixture');
        const neighbourWindow = await neighbourFixture();
        for (const direction of NEIGHBOUR_DIRECTIONS) {
            enter(direction.name);
            const result = {windows: fixtureWindows, neighbour_window: neighbourWindow};
            reference.directions.push(result);
            await sample(direction, result);
        }
        save();
        print('GREF overview transitions done');
    } catch (error) {
        armed = null;
        reference.error = String(error?.message ?? error);
        reference.stage = stage;
        printerr(`GREF overview transitions error: ${reference.error}`);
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
