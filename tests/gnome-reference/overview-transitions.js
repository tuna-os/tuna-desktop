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
// Sources relied on, gnome-shell tag 51.0 (js/ui/):
//   overviewControls.js:_onShowAppsButtonToggled: the Show Apps button eases
//     the state adjustment between 1 (window picker) and 2 (app grid).
//   overviewControls.js:_onSearchChanged: search fades the workspaces, the app
//     display, the thumbnails and the search controller.
//   searchController.js: SearchController is created with visible: false and no
//     opacity.
//   workspacesView.js: WorkspacesDisplay._workspacesViews, one per monitor, and
//     WorkspacesView._workspaces, one per workspace.
//   search.js:_updateSearchProgress: _scrollView shows once there are results.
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

function activeCard() {
    const view = controls()._workspacesDisplay?._workspacesViews?.[Main.layoutManager.primaryIndex];
    const workspace = view?._workspaces?.[global.workspace_manager.get_active_workspace_index()];
    return find(workspace, a => a instanceof St.Widget && a.has_style_class_name('workspace-background'));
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
    card: measure(activeCard()),
    app_display: measure(controls()._appDisplay),
    thumbnails: measure(controls()._thumbnailsBox),
    // The search controller is what GNOME fades; the results fill it.
    search_results: measure(controls()._searchController),
});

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
const DIRECTIONS = [
    {name: 'app-grid-show', times: GRID_TIMES, trigger: showApps(true)},
    {name: 'app-grid-hide', times: GRID_TIMES, trigger: showApps(false)},
    {
        name: 'search-show', times: SEARCH_TIMES, trigger: showSearch,
        // Every frame has the results, so none depends on how fast they came.
        ready: searchResults,
    },
    {name: 'search-clear', times: SEARCH_TIMES, trigger: clearSearch},
];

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
async function sample({name, times, trigger, ready}, result) {
    Object.assign(result, {name, transitions: [], samples: [], settled: null});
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
            result.samples.push({t_ms: ms, png, ...record()});
        }
    } finally {
        result.transitions = held.map(h => ({
            target: h.target.constructor.$gtype.name, property: h.name,
            duration_ms: h.duration, mode: h.mode, delay_ms: h.delay,
            // The sample at which GNOME issued it; 0 with the direction itself.
            since_ms: h.since,
        }));
    }
    await release();
    result.settled = {png: await screenshot(`overview-${name}-settled`), ...record()};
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
    };
    const save = () => GLib.file_set_contents(`${OUT}/overview-transitions.json`, JSON.stringify(reference, null, 1));
    try {
        enter('fixture');
        await Scripting.disableHelperAutoExit();
        // GNOME opens the overview at startup, with its own animation.
        Main.overview.hide();
        await Scripting.sleep(2000);
        Main.overview.show();
        await waitFor('the overview to open', () => Main.overview.visible &&
            !Main.overview.animationInProgress && controls()._stateAdjustment.value === 1);
        await Scripting.sleep(1500);
        await firstSearch();
        for (const direction of DIRECTIONS) {
            enter(direction.name);
            const result = {};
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
    }
}
