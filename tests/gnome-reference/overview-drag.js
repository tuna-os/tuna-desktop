// GNOME 51 overview window drag reference for Tuna Desktop's P-AN-07 row.
// Run as: gnome-shell --headless --virtual-monitor 1280x800 --automation-script overview-drag.js
// (scripts/tuna-gnome-reference --overview-drag). Writes
// OUT/overview-drag.json and OUT/overview-<direction>-<ms|settled>.png.
//
// The frozen-transition sampler of overview-transitions.js and the fixture of
// overview-thumbnails.js, with a virtual pointer. In the window picker,
// drag-begin presses a window preview and moves past the drag threshold,
// keeping the button held (right after moving to the preview, and checking
// that the press landed there); drag-cancel releases it over the wallpaper, where no
// target accepts it, so it snaps back. drag-revert then drags it again and
// releases it over another preview of the same workspace, whose drop target
// accepts the window without moving it. There is no fallback without the
// pointer.
//
// Sources relied on, gnome-shell tag 51.0 (js/ui/):
//   dnd.js:_gestureRecognized: a preview has no getDragActor, so the preview
//     itself is the drag actor, moved into Main.uiGroup. Its opacity is set to
//     dragActorOpacity, and one larger than dragActorMaxSize eases scale-x and
//     scale-y over SCALE_ANIMATION_TIME (250 ms) EASE_OUT_QUAD, its position
//     following in scale-x's new-frame handler.
//   dnd.js:_cancelDrag, _animateDragEnd: x, y, scale and opacity ease back over
//     SNAP_BACK_ANIMATION_TIME (250 ms) EASE_OUT_QUAD; then the actor returns
//     to its parent.
//   dnd.js:_dragActorDropped, _restoreDragActor: a target whose acceptDrop
//     returns true, for a draggable made with restoreOnSuccess (the preview is),
//     sets the actor back at its source at once with opacity 0, and eases its
//     opacity back over REVERT_ANIMATION_TIME (750 ms) EASE_OUT_QUAD. Only then
//     does drag-end fire, and window-drag-end with it, so the dash's return to
//     opacity 255 starts after those 750 ms: the sampler completes a held
//     transition once the sample time reaches its end, to sample what follows.
//   workspace.js:acceptDrop: a drop of a window of the workspace itself returns
//     false. The script makes the workspace accept it without moving it, as a
//     target would that has nothing to change; the real move is not measured.
//   src/st/st-dnd-start-gesture.c: the drag starts when a motion it was given
//     is past StSettings:drag-threshold from the press it was given.
//   windowPreview.js: dragActorMaxSize WINDOW_DND_SIZE (256), dragActorOpacity
//     DRAGGING_WINDOW_OPACITY (100); _onDragBegin sets inDrag and hides the
//     overlay without animation.
//   dash.js:_onWindowDragBegin, _onWindowDragEnd: the dash eases to opacity 128
//     EASE_OUT_QUAD and back to 255 EASE_IN_QUAD, each over
//     Overview.ANIMATION_TIME / 2 (125 ms).
//   workspace.js:_addWindowClone: the preview's drag signals call
//     Main.overview.beginWindowDrag, cancelledWindowDrag and endWindowDrag.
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
// scripts/tuna-overview-drag-reference expects these times and names.
const TIMES = [0, 50, 100, 125, 150, 200, 250, 300];
// The revert lasts 750 ms and the dash fades back 125 ms after it.
const REVERT_TIMES = [0, 125, 250, 375, 500, 625, 750, 813, 875, 900];
const timesOf = name => name === 'drag-revert' ? REVERT_TIMES : TIMES;
// Over the wallpaper: no workspace card, thumbnail, dash or hot corner.
const AWAY = [20, 700];
const EASE_PARAMS = new Set(['duration', 'mode', 'delay', 'repeatCount',
    'autoReverse', 'animationRequired', 'onComplete', 'onStopped']);
const MODES = Object.fromEntries(Object.entries(Clutter.AnimationMode)
    .filter(([k, v]) => typeof v === 'number' && k === k.toUpperCase())
    .map(([k, v]) => [v, k]));

// ---- Frozen-transition sampler -------------------------------------------
let armed = null;

function hold(target, names) {
    // Every ease, also on actors that are never sampled, to explain a failure.
    armed.eases.push({target, type: target.constructor.$gtype.name, properties: names});
    for (const name of names) {
        const transition = target.get_transition(name);
        if (!transition || armed.held.some(h => h.transition === transition))
            continue;
        transition.pause();
        armed.held.push({
            target, name, transition,
            type: target.constructor.$gtype.name,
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
    for (let again = true; again;) {
        again = false;
        for (const h of armed.held.filter(attached)) {
            const at = Math.min(Math.max(ms - h.since - h.delay, 0), h.duration);
            h.transition.advance(at);
            h.transition.emit('new-frame', at);
            if (armed.finish && !h.finished && at === h.duration && ms > h.since) {
                // Its end starts what GNOME does next, which is held from here.
                h.finished = true;
                h.transition.start();
                await Scripting.sleep(100);
                again = true;
            }
        }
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

// ---- Input -------------------------------------------------------------------
// Each step waits for GNOME to paint, which it does after processing queued
// input, so a slow frame cannot merge a press or motion with the next step.
let pointer = null;
let pressed = false;

async function move(x, y) {
    pointer ??= global.stage.context.get_backend().get_default_seat()
        .create_virtual_device(Clutter.InputDeviceType.POINTER_DEVICE);
    pointer.notify_absolute_motion(GLib.get_monotonic_time(), x, y);
    await Scripting.sleep(20);
    await paintTwice();
}

async function button(down) {
    pointer.notify_button(GLib.get_monotonic_time(), Clutter.BUTTON_PRIMARY,
        down ? Clutter.ButtonState.PRESSED : Clutter.ButtonState.RELEASED);
    pressed = down;
    await Scripting.sleep(20);
    await paintTwice();
}

// Observes, without handling, what reaches the stage and what the gestures on
// the preview and its ancestors make of it, into `seen`. Returns the undo.
function watchInput(preview, seen) {
    const types = new Map([
        [Clutter.EventType.BUTTON_PRESS, 'button-press'],
        [Clutter.EventType.BUTTON_RELEASE, 'button-release'],
        [Clutter.EventType.MOTION, 'motion'],
    ]);
    const connected = [[global.stage, global.stage.connect('captured-event', (_stage, event) => {
        const type = types.get(event.type());
        if (type)
            seen.events.push({type, at: [...event.get_coords()]});
        return Clutter.EVENT_PROPAGATE;
    })]];
    for (let actor = preview; actor; actor = actor.get_parent()) {
        const owner = actor.constructor.$gtype.name;
        for (const action of actor.get_actions().filter(a => a.state !== undefined)) {
            connected.push([action, action.connect('notify::state', () => seen.gestureStates.push(
                // ClutterGestureState: 0 waiting, 1 possible, 2 recognizing,
                // 3 completed, 4 cancelled.
                {actor: owner, gesture: action.constructor.$gtype.name, state: action.state}))]);
        }
    }
    return () => connected.forEach(([object, id]) => object.disconnect(id));
}

// ---- Records ---------------------------------------------------------------
const controls = () => Main.overview._overview.controls;

// opacity is the actor's own; paint_opacity includes its ancestors'.
const measure = actor => ({
    visible: actor.visible,
    opacity: actor.opacity,
    paint_opacity: actor.get_paint_opacity(),
    rect: [...actor.get_transformed_position(), ...actor.get_transformed_size()],
});

// The preview is the drag actor; source_preview is the window inside it.
const record = preview => ({
    drag_actor: measure(preview),
    source_preview: measure(preview.window_container),
    dash: measure(controls().dash),
    strip: measure(controls()._thumbnailsBox),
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

// ---- Fixture ---------------------------------------------------------------
const clients = [];
function spawnClient(index) {
    const command = `${GLib.get_tmp_dir()}/gref-drag-command-${index}.json`;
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

// Two windows on the first workspace and one on the second, so the thumbnails
// strip shows; returns them.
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

function findPreviews(actor, found = []) {
    if (actor.constructor.$gtype.name.includes('WindowPreview'))
        found.push(actor);
    for (const child of actor.get_children())
        findPreviews(child, found);
    return found;
}

// ---- Directions --------------------------------------------------------------
// Why a press and motion started no drag, as far as the session can tell.
function diagnose(preview, seen) {
    const [x, y] = global.get_pointer();
    const under = seen.press &&
        global.stage.get_actor_at_pos(Clutter.PickMode.REACTIVE, ...seen.press);
    return {
        in_drag: preview.inDrag,
        window_drag_begin: seen.windowDragBegin,
        pointer: [x, y],
        under_press: under
            ? {type: under.constructor.$gtype.name, in_preview: preview.contains(under)} : null,
        preview: {position: preview.get_transformed_position(), size: preview.get_transformed_size()},
        eases: armed.eases.map(({target, type, properties}) =>
            ({type, on_preview: target === preview, properties})),
        press: seen.press,
        drag_threshold: St.Settings.get().drag_threshold,
        steps: seen.steps,
        events: seen.events,
        gesture_states: seen.gestureStates,
    };
}

// Fills `result` as it goes, so a failure leaves what was measured.
async function sample(name, preview, trigger, result, seen) {
    Object.assign(result, {name, in_drag: false, cancelled: false, reverted: false, accepted: false,
        transitions: [], samples: [], settled: null});
    let ended = false;
    const handlers = [
        ['window-drag-cancelled', () => (result.cancelled = true)],
        ['window-drag-begin', () => (seen.windowDragBegin = true)],
        ['window-drag-end', () => (ended = true)],
    ].map(([signal, callback]) => Main.overview.connect(signal, callback));
    armed = {held: [], eases: [], ms: 0, finish: name === 'drag-revert'};
    try {
        // The drag's own state, not an ease: GNOME decides what it animates.
        try {
            await trigger(result);
            if (name === 'drag-begin')
                await waitFor(`${name}: the preview to be dragged`, () => preview.inDrag);
            else if (name === 'drag-revert')
                await waitFor(`${name}: the drop to be accepted`, () => result.accepted);
            else
                await waitFor(`${name}: the drag to be cancelled`, () => result.cancelled);
        } catch (error) {
            if (name === 'drag-begin')
                seen.diagnostics = diagnose(preview, seen);
            throw error;
        }
        await Scripting.sleep(150); // companions GNOME issues a moment later
        result.in_drag = preview.inDrag;
        armed.held = armed.held.filter(attached);
        const {held} = armed;
        const parts = new Map([[preview, 'drag_actor'], [controls().dash, 'dash']]);
        try {
            for (const ms of timesOf(name)) {
                await seek(ms);
                const png = await screenshot(`overview-${name}-${String(ms).padStart(4, '0')}`);
                result.samples.push({t_ms: ms, png, ...record(preview)});
            }
        } finally {
            // Also what GNOME issued after a transition the sampler completed.
            result.transitions = armed.held.map(h => ({
                part: parts.get(h.target) ?? 'other',
                target: h.type, property: h.name,
                duration_ms: h.duration, mode: h.mode, delay_ms: h.delay,
                // When GNOME issued it, in the sampled time.
                since_ms: h.since,
            }));
        }
        await release();
        result.reverted = result.accepted && ended && !result.cancelled;
        result.settled = {png: await screenshot(`overview-${name}-settled`), ...record(preview)};
    } finally {
        armed = null;
        handlers.forEach(id => Main.overview.disconnect(id));
    }
}

export async function run() {
    let stage = null;
    const enter = name => {
        stage = name;
        // stdout may still be buffered when the session is killed.
        print(`GREF overview drag stage ${name}`);
        printerr(`GREF overview drag stage ${name}`);
    };
    const reference = {
        gnome_shell: Config.PACKAGE_VERSION,
        monitor: GLib.getenv('GREF_SIZE') ?? '1280x800',
        directions: [],
    };
    const save = () => GLib.file_set_contents(`${OUT}/overview-drag.json`, JSON.stringify(reference, null, 1));
    const seen = {press: null, windowDragBegin: false, steps: [], events: [], gestureStates: []};
    try {
        enter('fixture');
        await Scripting.disableHelperAutoExit();
        // GNOME opens the overview at startup, with its own animation.
        Main.overview.hide();
        await Scripting.sleep(2000);
        const settings = new Gio.Settings({schema_id: 'org.gnome.mutter'});
        settings.set_boolean('dynamic-workspaces', true);
        await move(...AWAY);
        const opened = await fixture();
        Main.overview.show();
        await waitFor('the overview to open', () => Main.overview.visible &&
            !Main.overview.animationInProgress && controls()._stateAdjustment.value === 1);
        await Scripting.sleep(1500);
        const preview = findPreviews(global.stage).find(p => p.metaWindow === opened[0]);
        if (!preview)
            throw new Error('the first window has no preview');
        const [x, y] = preview.window_container.get_transformed_position();
        const [width, height] = preview.window_container.get_transformed_size();
        const start = [x + width / 2, y + height / 2];
        // The hover growth and overlay finish before anything is held.
        await move(...start);
        await Scripting.sleep(1500);
        // Presses the preview and moves past the drag threshold, button held.
        const startDrag = async () => {
            seen.press = start;
            const unwatch = watchInput(preview, seen);
            const sent = what => seen.steps.push({sent: what, pointer: [...global.get_pointer()]});
            const aimed = () => {
                const [px, py] = global.get_pointer();
                return Math.hypot(px - start[0], py - start[1]) <= 2;
            };
            try {
                // GNOME stamps a press with the pointer position it holds then, and
                // run 52020152198 pressed at y 0 after the pointer had rested on the
                // preview for 1.5 s, so a drag could never start. Move to the preview
                // right before the press, nudged so that a motion is sent even if the
                // pointer is already there, and release and retry a press that landed
                // anywhere else.
                for (let attempt = 1; ; attempt++) {
                    await move(start[0] + 1, start[1] + 1);
                    await move(...start);
                    sent('aim');
                    if (aimed()) {
                        await button(true);
                        sent('press');
                        if (aimed())
                            break;
                        await button(false);
                    }
                    if (attempt === 3)
                        throw new Error(`the press missed the preview (pointer ${global.get_pointer().slice(0, 2)}, wanted ${start.map(Math.round)})`);
                }
                for (let step = 1; step <= 6; step++) {
                    await move(start[0] + 10 * step, start[1] + 10 * step);
                    sent('motion');
                }
            } finally {
                unwatch();
            }
        };
        const directions = [
            ['drag-begin', startDrag],
            ['drag-cancel', async () => button(false)],
            ['drag-revert', async result => {
                // The workspace refuses its own windows; the script lets it accept this
                // one, untouched, for the release only.
                const workspace = preview._workspace;
                const accepts = Object.getOwnPropertyDescriptor(workspace, 'acceptDrop');
                workspace.acceptDrop = () => {
                    result.accepted = true;
                    return true;
                };
                try {
                    await button(false);
                    await waitFor('drag-revert: the drop to be accepted', () => result.accepted);
                } finally {
                    if (accepts)
                        Object.defineProperty(workspace, 'acceptDrop', accepts);
                    else
                        delete workspace.acceptDrop;
                }
            }],
        ];
        for (const [name, trigger] of directions) {
            // Moved while nothing is held, so the release is all that is sampled.
            if (name === 'drag-cancel') {
                await move(...AWAY);
                await Scripting.sleep(500);
            }
            if (name === 'drag-revert') {
                // Drag it again, once the cancelled one is back, and hold it over
                // another preview of the workspace.
                await move(...start);
                await Scripting.sleep(1500);
                await startDrag();
                await waitFor('drag-revert: the preview to be dragged', () => preview.inDrag);
                await Scripting.sleep(1500);
                const other = findPreviews(global.stage).find(p => p.metaWindow === opened[1]);
                if (!other)
                    throw new Error('the second window has no preview');
                const [ox, oy] = other.window_container.get_transformed_position();
                const [ow, oh] = other.window_container.get_transformed_size();
                await move(ox + ow / 2, oy + oh / 2);
                await Scripting.sleep(500);
            }
            enter(name);
            const result = {};
            reference.directions.push(result);
            await sample(name, preview, trigger, result, seen);
        }
        save();
        print('GREF overview drag done');
    } catch (error) {
        armed = null;
        reference.error = String(error?.message ?? error);
        reference.stage = stage;
        printerr(`GREF overview drag error: ${reference.error}`);
        printerr(error?.stack ?? new Error(reference.error).stack);
        if (seen.diagnostics) {
            reference.diagnostics = seen.diagnostics;
            printerr(`GREF overview drag diagnostics ${JSON.stringify(seen.diagnostics)}`);
        }
        save();
        throw error;
    } finally {
        if (pressed)
            await button(false);
        for (const client of clients) {
            if (!client.get_if_exited())
                client.force_exit();
        }
    }
}
