// GNOME 51 workspace thumbnails add and collapse, and thumbnail strip appearing
// and going, reference for Tuna Desktop's P-AN-07 row.
// Run as: gnome-shell --headless --virtual-monitor 1280x800 --automation-script overview-thumbnails.js
// (scripts/tuna-gnome-reference --overview-thumbnails). Writes
// OUT/overview-thumbnails.json and OUT/overview-<direction>-<ms|settled>.png.
//
// The frozen-transition sampler of overview-transitions.js, extended for a
// chain: GNOME issues each thumbnail step from the completion of the one before
// it, so a held transition whose end the sample time has reached is completed,
// and the step GNOME issues then is held from that end. since_ms is that time.
//
// With the overview on the window picker and three workspaces (two occupied and
// the empty one), thumbnail-add moves a window onto the empty workspace, so
// GNOME appends one; thumbnail-collapse then empties the second workspace, so
// GNOME removes it. Then, from two workspaces with the strip hidden (the
// overview closed and opened again, so no thumbnail is left over), strip-appear
// moves a window onto the empty workspace and strip-disappear moves it back.
// The sampler holds every ease(), ease_property() and adjustment ease the move
// starts, not only the strip's, and in those two directions the implicit
// 'allocation' transitions that move the window previews.
//
// Sources relied on, gnome-shell tag 51.0 (js/ui/):
//   workspaceThumbnail.js:_updateShouldShow: with dynamic workspaces the strip
//     shows for more than two.
//   workspaceThumbnail.js:addThumbnails: a new thumbnail starts slid out
//     (slide-position 1) and collapsed (collapse-fraction 1).
//   workspaceThumbnail.js:_updateStates: removed thumbnails ease slide-position
//     to 1, then collapse-fraction to 1; new ones ease collapse-fraction to 0,
//     then slide-position to 0; each with ease_property() (200 ms), and each
//     next step from onComplete through _queueUpdateStates.
//   workspaceThumbnail.js:_queueUpdateStates: a BEFORE_REDRAW later.
//   environment.js:_easeAnimatableProperty: ease_property() adds a
//     Clutter.PropertyTransition named after the property and completes on its
//     'stopped' signal.
//   windowManager.js:_checkWorkspaces: GNOME keeps one empty workspace at the
//     end and removes the other empty ones.
//   overviewControls.js: on the thumbnails box's notify::should-show it is
//     shown and its expand-fraction eased with ease_property() (250 ms); the
//     controls layout, which places the cards, reads expandFraction.
//   workspaceThumbnail.js:_updateStates: does nothing while the strip hides, so
//     a removed thumbnail can stay behind in a hidden strip.
//   workspacesView.js: WorkspacesDisplay._workspacesViews, one per monitor, and
//     WorkspacesView._workspaces, one per workspace.
//   windowPreview.js: WindowPreview.metaWindow, and window_container.
//   workspace.js:animateAllocation: a changed window layout allocates a preview
//     between save_easing_state() and restore_easing_state() (200 ms), so the
//     'allocation' transition goes through no ease(). WorkspaceLayout.
//     vfunc_allocate only retargets it while it runs (set_final).
//   workspace.js:Workspace._doRemoveWindow: freezes the layout until the card
//     changes size or 750 ms pass.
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
// scripts/tuna-overview-thumbnails-reference expects these times and names.
// Each direction chains two 200 ms eases (workspaceThumbnail.js:
// SLIDE_ANIMATION_TIME, RESCALE_ANIMATION_TIME), so the times run past 400 ms.
const TIMES = [0, 50, 100, 150, 200, 250, 300, 350, 400, 450];
// The strip directions hold every transition, so they also run past the 500 ms
// of the panel's workspace dot (panel.js:WorkspaceDot), which starts with them.
const STRIP_TIMES = [...TIMES, 500, 550, 600];
// What GNOME eases on a thumbnail as it is added or removed.
const THUMBNAIL_PROPERTIES = ['slide-position', 'collapse-fraction'];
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
        transition.pause();
        const held = {
            target, name, transition,
            type: target.constructor.$gtype.name,
            since: armed.ms,
            duration: transition.get_duration(),
            delay: transition.get_delay(),
            mode: String(MODES[transition.get_progress_mode()] ?? transition.get_progress_mode()),
            // Completed by the sampler, or gone with its actor.
            done: false,
            destroyed: false,
        };
        // GNOME destroys a removed thumbnail; it must not be asked anything then.
        if (target instanceof Clutter.Actor)
            target.connect('destroy', () => (held.destroyed = true));
        armed.held.push(held);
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
// An implicit transition exists once the easing state is restored.
const restoreEasingState = Clutter.Actor.prototype.restore_easing_state;
Clutter.Actor.prototype.restore_easing_state = function () {
    restoreEasingState.call(this);
    if (armed?.layout)
        hold(this, ['allocation']);
};
const adjustmentEase = St.Adjustment.prototype.ease;
St.Adjustment.prototype.ease = function (value, params) {
    const result = adjustmentEase.call(this, value, params);
    if (armed)
        hold(this, ['value']);
    return result;
};

// Whether GNOME still runs the transition: a later ease() replaces it.
const attached = h => !h.destroyed && h.target.get_transition(h.name) === h.transition;
const running = h => !h.done && attached(h);
const end = h => h.since + h.delay + h.duration;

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

// Completes, in the order they end, the held transitions that end by `ms`.
async function finishUpTo(ms) {
    for (;;) {
        const [next] = armed.held.filter(h => running(h) && end(h) <= ms).sort((a, b) => end(a) - end(b));
        if (!next)
            return;
        armed.ms = end(next);
        next.transition.advance(next.duration);
        next.transition.emit('new-frame', next.duration);
        next.transition.start();
        await waitFor(`${next.name} to complete`, () => !attached(next));
        next.done = true;
        await paintTwice(); // the next step is issued from a BEFORE_REDRAW later
    }
}

async function apply(ms) {
    for (const h of armed.held.filter(running)) {
        const at = Math.min(Math.max(ms - h.since - h.delay, 0), h.duration);
        h.transition.advance(at);
        h.transition.emit('new-frame', at);
    }
    await paintTwice();
}

async function seek(ms) {
    await finishUpTo(ms);
    armed.ms = ms;
    await apply(ms);
    // That layout retargeted the previews' moves to this sample's card size.
    if (armed.layout)
        await apply(ms);
}

async function release() {
    const held = armed.held.filter(running);
    armed = null;
    for (const h of held)
        h.transition.start();
    await Scripting.sleep(1500);
}

// ---- Records ---------------------------------------------------------------
const controls = () => Main.overview._overview.controls;
const box = () => controls()._thumbnailsBox;

// opacity is the actor's own; paint_opacity includes its ancestors'.
function measure(actor) {
    return {
        visible: actor.visible,
        opacity: actor.opacity,
        paint_opacity: actor.get_paint_opacity(),
        rect: [...actor.get_transformed_position(), ...actor.get_transformed_size()],
    };
}

// Follows a thumbnail across samples, as its index changes.
const ids = new Map();
function id(thumbnail) {
    if (!ids.has(thumbnail))
        ids.set(thumbnail, ids.size + 1);
    return ids.get(thumbnail);
}

const record = () => ({
    n_workspaces: global.workspace_manager.n_workspaces,
    strip: measure(box()),
    thumbnails: box()._thumbnails.map(t => ({
        id: id(t),
        ...measure(t),
        collapse_fraction: t.collapse_fraction,
        slide_position: t.slide_position,
    })),
});

const workspaceActors = () => controls()._workspacesDisplay
    ._workspacesViews[Main.layoutManager.primaryIndex]._workspaces;

function find(actor, matches, found = []) {
    if (matches(actor))
        found.push(actor);
    for (const child of actor.get_children())
        find(child, matches, found);
    return found;
}

function activeCard() {
    const active = workspaceActors()[global.workspace_manager.get_active_workspace_index()];
    const [card] = active ? find(active,
        a => a instanceof St.Widget && a.has_style_class_name('workspace-background')) : [];
    return card ? measure(card) : null;
}

// Every workspace's previews, as the moved window changes workspace.
const previews = () => workspaceActors().flatMap((workspace, index) =>
    find(workspace, a => a.constructor.$gtype.name.includes('WindowPreview')).map(p => ({
        id: p.metaWindow.get_stable_sequence(),
        workspace: index,
        ...measure(p.window_container),
    }))).sort((a, b) => a.id - b.id);

// The strip directions' record: also what the strip's height moves.
function stripRecord() {
    const {strip, ...rest} = record();
    return {
        ...rest,
        strip: {...strip, expand_fraction: box().expandFraction},
        card: activeCard(),
        previews: previews(),
    };
}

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

// ---- Fixture ---------------------------------------------------------------
const clients = [];
function spawnClient(index) {
    const command = `${GLib.get_tmp_dir()}/gref-thumbnails-command-${index}.json`;
    GLib.file_set_contents(command, JSON.stringify({action: 'none', generation: 0}));
    const launcher = new Gio.SubprocessLauncher({flags: Gio.SubprocessFlags.NONE});
    launcher.setenv('TUNA_LIFECYCLE_COMMAND', command, true);
    launcher.setenv('GDK_BACKEND', 'wayland', true);
    clients.push(launcher.spawnv(['/usr/bin/python3', '/proof-lib/tuna-window-lifecycle-client.py']));
}

const windows = () => global.get_window_actors().map(a => a.meta_window)
    .filter(w => w.get_title()?.startsWith('Lifecycle'));

// Opens one more window and returns it.
async function openWindow() {
    const before = windows();
    spawnClient(before.length);
    await waitFor(`window ${before.length + 1}`, () => windows().length > before.length);
    await Scripting.sleep(500);
    return windows().find(w => !before.includes(w));
}

// Two windows on the first workspace and one on the second; returns them.
async function fixture() {
    global.workspace_manager.get_workspace_by_index(0).activate(global.get_current_time());
    const opened = [await openWindow(), await openWindow(), await openWindow()];
    opened[2].change_workspace_by_index(1, false);
    await Scripting.sleep(1500);
    const workspaces = opened.map(w => w.get_workspace().index());
    if (global.workspace_manager.n_workspaces !== 3 || workspaces.join() !== '0,0,1' ||
        global.workspace_manager.get_active_workspace_index() !== 0)
        throw new Error(`fixture wrong (n ${global.workspace_manager.n_workspaces}, windows ${workspaces})`);
    return opened;
}

async function openOverview() {
    Main.overview.show();
    await waitFor('the overview to open', () => Main.overview.visible &&
        !Main.overview.animationInProgress && controls()._stateAdjustment.value === 1);
    await Scripting.sleep(1500);
}

// From the directions before: every window back on the first workspace, with the
// overview closed meanwhile so that no thumbnail is left over.
async function stripFixture(opened) {
    Main.overview.hide();
    await Scripting.sleep(2000);
    for (const window of opened)
        window.change_workspace_by_index(0, false);
    await Scripting.sleep(1500);
    await openOverview();
}

function checkStrip(name, {workspaces, visible}) {
    const n = global.workspace_manager.n_workspaces;
    if (box().visible !== visible)
        throw new Error(`${name}: the strip is ${box().visible ? 'visible' : 'hidden'} before it ${visible ? 'goes' : 'appears'}`);
    if (n !== workspaces || global.workspace_manager.get_active_workspace_index() !== 0)
        throw new Error(`${name}: fixture wrong (n ${n}, expected ${workspaces})`);
}

// ---- Directions --------------------------------------------------------------
const isThumbnailStep = h => THUMBNAIL_PROPERTIES.includes(h.name) && h.type.endsWith('WorkspaceThumbnail');
const isStripStep = h => h.name === 'expand-fraction' && h.type.endsWith('ThumbnailsBox');

// Fills `result` as it goes, so a failure leaves what was measured.
async function sample({name, trigger, step = isThumbnailStep, what = 'a thumbnail transition', state = record,
    layout = false, times = TIMES}, result) {
    Object.assign(result, {name, transitions: [], samples: [], settled: null});
    armed = {held: [], ms: 0, layout};
    trigger();
    await waitFor(`${name}: ${what}`, () => armed.held.some(step));
    await Scripting.sleep(150); // companions GNOME issues a moment later
    const {held} = armed;
    try {
        for (const ms of times) {
            await seek(ms);
            const png = await screenshot(`overview-${name}-${String(ms).padStart(4, '0')}`);
            result.samples.push({t_ms: ms, png, ...state()});
        }
    } finally {
        // A transition GNOME replaced never ran.
        result.transitions = held.filter(h => h.done || attached(h)).map(h => ({
            target: h.type, property: h.name,
            duration_ms: h.duration, mode: h.mode, delay_ms: h.delay,
            // When GNOME issued it, in the sampled time.
            since_ms: h.since,
        }));
    }
    await release();
    result.settled = {png: await screenshot(`overview-${name}-settled`), ...state()};
}

export async function run() {
    let stage = null;
    const enter = name => {
        stage = name;
        // stdout may still be buffered when the session is killed.
        print(`GREF overview thumbnails stage ${name}`);
        printerr(`GREF overview thumbnails stage ${name}`);
    };
    const reference = {
        gnome_shell: Config.PACKAGE_VERSION,
        monitor: GLib.getenv('GREF_SIZE') ?? '1280x800',
        directions: [],
    };
    const save = () => GLib.file_set_contents(`${OUT}/overview-thumbnails.json`, JSON.stringify(reference, null, 1));
    try {
        enter('fixture');
        await Scripting.disableHelperAutoExit();
        // GNOME opens the overview at startup, with its own animation.
        Main.overview.hide();
        await Scripting.sleep(2000);
        const settings = new Gio.Settings({schema_id: 'org.gnome.mutter'});
        settings.set_boolean('dynamic-workspaces', true);
        const opened = await fixture();
        await openOverview();
        if (!box().visible || box()._thumbnails.length !== 3)
            throw new Error(`strip wrong (visible ${box().visible}, ${box()._thumbnails.length} thumbnails)`);
        const directions = [
            {name: 'thumbnail-add', trigger: () => opened[0].change_workspace_by_index(2, false)},
            {name: 'thumbnail-collapse', trigger: () => opened[2].change_workspace_by_index(0, false)},
        ];
        const strip = {step: isStripStep, what: 'the strip\'s expand-fraction transition', state: stripRecord,
            layout: true, times: STRIP_TIMES};
        directions.push(
            {name: 'strip-appear', ...strip, before: {workspaces: 2, visible: false},
                setup: () => stripFixture(opened),
                trigger: () => {
                    opened[0].change_workspace_by_index(1, false);
                    // GNOME unfreezes the first workspace on the strip's first
                    // frame. Here that is the first seek that resizes the card,
                    // so unfreeze at 0 ms instead.
                    workspaceActors()[0]._container.layout_manager.layout_frozen = false;
                }},
            {name: 'strip-disappear', ...strip, before: {workspaces: 3, visible: true},
                trigger: () => opened[0].change_workspace_by_index(0, false)});
        for (const direction of directions) {
            enter(direction.name);
            await direction.setup?.();
            if (direction.before)
                checkStrip(direction.name, direction.before);
            const result = {};
            reference.directions.push(result);
            await sample(direction, result);
        }
        save();
        print('GREF overview thumbnails done');
    } catch (error) {
        armed = null;
        reference.error = String(error?.message ?? error);
        reference.stage = stage;
        printerr(`GREF overview thumbnails error: ${reference.error}`);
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
