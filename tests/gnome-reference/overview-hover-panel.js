// GNOME 51 window preview hover reference for Tuna Desktop's P-AN-07 row.
// Run as: gnome-shell --headless --virtual-monitor 1280x800 --automation-script overview-hover-panel.js
// (scripts/tuna-gnome-reference --overview-hover-panel). Writes
// OUT/overview-hover-panel.json and OUT/overview-<direction>-<ms|settled>.png.
//
// The frozen-transition sampler of overview-transitions.js, with one test
// window in the window picker and a virtual pointer moved onto its preview and
// off again: first a 640x480 window, then, replacing it, a portrait 360x560 one,
// then a square 480x480 one (the -portrait and -square directions). GNOME hides the overlay only after an idle timeout
// (WINDOW_OVERLAY_IDLE_HIDE_TIMEOUT, 750 ms in the source): that wait is not
// sampled, and time 0 of hover-leave is when GNOME issues the transitions.
// Where the virtual pointer starts no transition within a bounded wait, the
// preview's own showOverlay(true) or hideOverlay(true) starts it instead; each
// direction records which in `input`.
//
// Then the panel's background, in `panel`. _panel.scss gives #panel a CSS
// transition-duration, and no ease() runs it: st_widget_recompute_style starts
// an StThemeNodeTransition with its own ClutterTimeline, held in StWidget's
// private transition_animation, which a script cannot pause or seek. So it is
// sampled in real time, slowed down: st_theme_node_get_transition_duration
// multiplies by St.Settings' slow_down_factor. #overviewGroup is given a flat
// light colour, and one pixel of the panel clear of text and icons is picked
// repeatedly while the overview opens (panel-overview-show) and closes
// (panel-overview-hide). A failure here is recorded in panel.error and leaves
// the hover results.
//
// Sources relied on, gnome-shell tag 51.0:
//   js/ui/windowPreview.js: a Clutter.MotionController calls _onEnter and
//     _onLeave; showOverlay(animate) and hideOverlay(animate) ease the title,
//     the close button and window_container; _adjustOverlayOffsets follows its scale.
//   js/ui/scripting.js: createTestWindow, waitTestWindows, destroyTestWindows.
//   data/theme/gnome-shell-sass/widgets/_panel.scss: $panel_transition_duration.
//   src/st/st-widget.c: st_widget_recompute_style, transition_animation.
//   src/st/st-theme-node-transition.c: st_theme_node_transition_new.
//   src/st/st-theme-node.c: st_theme_node_get_transition_duration.
//   js/ui/panel.js: the overview pseudo class, on 'showing' and 'hiding'.
//   js/ui/layout.js: overviewGroup, shown for as long as the overview is.
import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Shell from 'gi://Shell';
import St from 'gi://St';
import * as Config from 'resource:///org/gnome/shell/misc/config.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as Scripting from 'resource:///org/gnome/shell/ui/scripting.js';

Gio._promisify(Shell.Screenshot.prototype, 'screenshot');
Gio._promisify(Shell.Screenshot.prototype, 'pick_color');

const OUT = GLib.getenv('GREF_OUT') ?? '/out';
// scripts/tuna-overview-hover-panel-reference expects these times and names.
const TIMES = [0, 50, 100, 150, 200, 250];
// Over the wallpaper: no preview, dash or hot corner.
const AWAY = [20, 700];
// The panel: gnome-shell's $panel_transition_duration, how much it is slowed
// down, what lies behind it in the overview and the time between two samples.
const PANEL_FADE_MS = 250;
const SLOW_DOWN = 20;
const BACKDROP = [204, 204, 204];
const PANEL_STEP_MS = 100;
// The test windows, one at a time, and what their directions are called.
const WINDOWS = [
    {width: 640, height: 480, suffix: ''},
    {width: 360, height: 560, suffix: '-portrait'},
    {width: 480, height: 480, suffix: '-square'},
];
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

// ---- Input and records -----------------------------------------------------
let pointer = null;

async function move(x, y) {
    pointer ??= global.stage.context.get_backend().get_default_seat()
        .create_virtual_device(Clutter.InputDeviceType.POINTER_DEVICE);
    // Two motions, so there is one even if the pointer is already there.
    for (const nudge of [1, 0]) {
        pointer.notify_absolute_motion(GLib.get_monotonic_time(), x + nudge, y + nudge);
        await Scripting.sleep(20);
    }
}

function findPreviews(actor, found = []) {
    if (actor.constructor.$gtype.name.includes('WindowPreview'))
        found.push(actor);
    for (const child of actor.get_children())
        findPreviews(child, found);
    return found;
}

// The parts of the preview that hovering moves.
const parts = preview => ({
    window: preview.window_container,
    title: preview._title,
    close_button: preview._closeButton,
});

// opacity is the actor's own; paint_opacity includes its ancestors'.
const measure = actor => ({
    visible: actor.visible,
    opacity: actor.opacity,
    paint_opacity: actor.get_paint_opacity(),
    scale: [actor.scale_x, actor.scale_y],
    rect: [...actor.get_transformed_position(), ...actor.get_transformed_size()],
});

const record = preview => Object.fromEntries(
    Object.entries(parts(preview)).map(([name, actor]) => [name, measure(actor)]));

async function screenshot(name) {
    const file = Gio.File.new_for_path(`${OUT}/${name}.png`);
    const stream = file.replace(null, false, Gio.FileCreateFlags.NONE, null);
    await new Shell.Screenshot().screenshot(false, stream);
    stream.close(null);
    return `${name}.png`;
}

async function poll(condition, tries) {
    for (let i = 0; i < tries && !condition(); i++)
        await Scripting.sleep(50);
    return condition();
}

async function waitFor(what, condition) {
    if (!await poll(condition, 100))
        throw new Error(`timed out waiting for ${what}`);
}

// What explains a hover that started no transition.
function diagnose(preview) {
    const [x, y] = global.get_pointer();
    const picked = global.stage.get_actor_at_pos(Clutter.PickMode.REACTIVE, x, y);
    const overlay = actor => ({visible: actor.visible, opacity: actor.opacity});
    return {
        pointer: [x, y],
        picked: picked?.constructor.$gtype.name ?? null,
        picked_in_preview: !!picked && (picked === preview || preview.contains(picked)),
        overlay_enabled: preview.overlayEnabled,
        overlay_shown: preview._overlayShown,
        title: overlay(preview._title),
        close_button: overlay(preview._closeButton),
        animations_enabled: St.Settings.get().enable_animations,
    };
}

// Move the pointer to `target`; where GNOME then starts nothing, call the
// preview's `method` as its hover handlers do.
async function hover(name, preview, target, method, result) {
    const started = () => armed.held.length > 0;
    await move(...target);
    // 3 s: hover-leave first waits out GNOME's 750 ms idle timeout.
    if (await poll(started, 60))
        return;
    result.input = 'signal';
    const fail = what => {
        result.diagnostics = diagnose(preview);
        throw new Error(`${what}; ${JSON.stringify(result.diagnostics)}`);
    };
    if (typeof preview[method] !== 'function')
        fail(`${name}: the preview has no ${method} method`);
    preview[method](true);
    if (!started())
        fail(`timed out waiting for ${name}: a transition`);
}

const controls = () => Main.overview._overview.controls;

// Opens one test window and the overview; returns its only preview, at rest.
async function openPreview({width, height}) {
    await Scripting.createTestWindow({width, height});
    await Scripting.waitTestWindows();
    await Scripting.sleep(1000);
    Main.overview.show();
    await waitFor('the overview to open', () => Main.overview.visible &&
        !Main.overview.animationInProgress && controls()._stateAdjustment.value === 1);
    await Scripting.sleep(1500);
    const previews = findPreviews(global.stage);
    if (previews.length !== 1)
        throw new Error(`expected one window preview, found ${previews.length}`);
    const [preview] = previews;
    if (preview._title.visible)
        throw new Error('the preview overlay is shown before the pointer is on it');
    return preview;
}

// Leaves the overview closed and without a window, the pointer on nothing.
async function closePreview(preview) {
    await move(...AWAY);
    await waitFor('the overlay to hide',
        () => !preview._title.visible && !preview._closeButton.visible);
    Main.overview.hide();
    await waitFor('the overview to close', () => !Main.overview.visible);
    await Scripting.destroyTestWindows();
    await waitFor('the test window to go', () => global.get_window_actors().length === 0);
}

// Fills `result` as it goes, so a failure leaves what was measured.
async function sample(name, preview, previewSize, target, method, result) {
    Object.assign(result, {name, input: 'pointer', preview_size: previewSize,
        transitions: [], samples: [], settled: null});
    armed = {held: [], ms: 0};
    await hover(name, preview, target, method, result);
    await Scripting.sleep(150); // companions GNOME issues a moment later
    armed.held = armed.held.filter(attached);
    const {held} = armed;
    const names = new Map(Object.entries(parts(preview)).map(([part, actor]) => [actor, part]));
    try {
        for (const ms of TIMES) {
            await seek(ms);
            const png = await screenshot(`overview-${name}-${String(ms).padStart(4, '0')}`);
            result.samples.push({t_ms: ms, png, ...record(preview)});
        }
    } finally {
        result.transitions = held.map(h => ({
            part: names.get(h.target) ?? 'other',
            target: h.target.constructor.$gtype.name, property: h.name,
            duration_ms: h.duration, mode: h.mode, delay_ms: h.delay,
            // The sample at which GNOME issued it; 0 with the direction itself.
            since_ms: h.since,
        }));
    }
    await release();
    result.settled = {png: await screenshot(`overview-${name}-settled`), ...record(preview)};
}

async function pick(point) {
    const [color] = await new Shell.Screenshot().pick_color(...point);
    return [color.red, color.green, color.blue];
}

// One fade of the panel, in real time from `start()` to past its end.
async function fadePanel(point, start, done, result) {
    result.from = await pick(point);
    const t0 = GLib.get_monotonic_time();
    start();
    let elapsed = 0;
    while (elapsed < PANEL_FADE_MS * SLOW_DOWN + 1000) {
        await Scripting.sleep(PANEL_STEP_MS);
        elapsed = (GLib.get_monotonic_time() - t0) / 1000;
        result.samples.push({t_ms: elapsed, color: await pick(point)});
    }
    await waitFor(`${result.name} to finish`, done);
    await Scripting.sleep(1000);
    result.to = await pick(point);
}

// Fills `panel` as it goes. Takes the last hovered preview's window away first.
async function samplePanel(preview, panel) {
    const settings = St.Settings.get();
    const group = Main.layoutManager.overviewGroup;
    const factor = settings.slow_down_factor;
    const style = group.get_style();
    try {
        await closePreview(preview);
        await Scripting.sleep(1000);
        const monitor = Main.layoutManager.primaryMonitor;
        const [, top] = Main.panel.get_transformed_position();
        const [, height] = Main.panel.get_transformed_size();
        // Between the Activities button and the clock.
        panel.point = [Math.round(monitor.x + monitor.width / 4), Math.floor(top + height / 2)];
        group.set_style(`background-color: rgb(${BACKDROP.join(', ')});`);
        settings.slow_down_factor = SLOW_DOWN;
        for (const [name, start, done] of [
            ['panel-overview-show', () => Main.overview.show(),
                () => Main.overview.visible && !Main.overview.animationInProgress],
            ['panel-overview-hide', () => Main.overview.hide(), () => !Main.overview.visible],
        ]) {
            const result = {name, from: null, samples: [], to: null};
            panel.directions.push(result);
            await fadePanel(panel.point, start, done, result);
        }
    } finally {
        settings.slow_down_factor = factor;
        group.set_style(style);
    }
}

export async function run() {
    let stage = null;
    const enter = name => {
        stage = name;
        // stdout may still be buffered when the session is killed.
        print(`GREF overview hover panel stage ${name}`);
        printerr(`GREF overview hover panel stage ${name}`);
    };
    const reference = {
        gnome_shell: Config.PACKAGE_VERSION,
        monitor: GLib.getenv('GREF_SIZE') ?? '1280x800',
        directions: [],
    };
    const save = () => GLib.file_set_contents(`${OUT}/overview-hover-panel.json`, JSON.stringify(reference, null, 1));
    try {
        enter('fixture');
        await Scripting.disableHelperAutoExit();
        // GNOME opens the overview at startup, with its own animation.
        Main.overview.hide();
        await Scripting.sleep(2000);
        await move(...AWAY);
        let preview = null;
        for (const size of WINDOWS) {
            enter(`fixture${size.suffix}`);
            if (preview)
                await closePreview(preview);
            preview = await openPreview(size);
            const [x, y] = preview.window_container.get_transformed_position();
            // The resting size, for both directions.
            const previewSize = preview.window_container.get_transformed_size();
            const [width, height] = previewSize;
            for (const [direction, target, method] of [
                ['hover-enter', [x + width / 2, y + height / 2], 'showOverlay'],
                ['hover-leave', AWAY, 'hideOverlay'],
            ]) {
                const name = `${direction}${size.suffix}`;
                enter(name);
                const result = {};
                reference.directions.push(result);
                await sample(name, preview, [...previewSize], target, method, result);
            }
        }
        save(); // the hover results, whatever becomes of the panel's
        enter('panel');
        const panel = reference.panel = {slow_down_factor: SLOW_DOWN, backdrop: BACKDROP,
            point: null, directions: []};
        try {
            await samplePanel(preview, panel);
        } catch (error) {
            panel.error = String(error?.message ?? error);
            printerr(`GREF overview hover panel error in the panel series: ${panel.error}`);
        }
        save();
        print('GREF overview hover panel done');
    } catch (error) {
        armed = null;
        reference.error = String(error?.message ?? error);
        reference.stage = stage;
        printerr(`GREF overview hover panel error: ${reference.error}`);
        printerr(error?.stack ?? new Error(reference.error).stack);
        save();
        throw error;
    }
}
