// GNOME 51 window preview hover reference for Tuna Desktop's P-AN-07 row.
// Run as: gnome-shell --headless --virtual-monitor 1280x800 --automation-script overview-hover-panel.js
// (scripts/tuna-gnome-reference --overview-hover-panel). Writes
// OUT/overview-hover-panel.json and OUT/overview-<direction>-<ms|settled>.png.
//
// The frozen-transition sampler of overview-transitions.js, with one test
// window in the window picker and a virtual pointer moved onto its preview and
// off again. GNOME hides the overlay only after an idle timeout
// (WINDOW_OVERLAY_IDLE_HIDE_TIMEOUT, 750 ms in the source): that wait is not
// sampled, and time 0 of hover-leave is when GNOME issues the transitions.
//
// The panel's background is not captured. _panel.scss gives #panel a CSS
// transition-duration, and no ease() runs it: st_widget_recompute_style starts
// an StThemeNodeTransition with its own ClutterTimeline, held in StWidget's
// private transition_animation. A script cannot reach that timeline to pause or
// seek it, so it cannot be sampled at fixed animation times.
//
// Sources relied on, gnome-shell tag 51.0:
//   js/ui/windowPreview.js: a Clutter.MotionController calls _onEnter and
//     _onLeave; showOverlay and hideOverlay ease the title, the close button
//     and window_container; _adjustOverlayOffsets follows its scale.
//   data/theme/gnome-shell-sass/widgets/_panel.scss: $panel_transition_duration.
//   src/st/st-widget.c: st_widget_recompute_style, transition_animation.
//   src/st/st-theme-node-transition.c: st_theme_node_transition_new.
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
// scripts/tuna-overview-hover-panel-reference expects these times and names.
const TIMES = [0, 50, 100, 150, 200, 250];
// Over the wallpaper: no preview, dash or hot corner.
const AWAY = [20, 700];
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

function move(x, y) {
    pointer ??= global.stage.context.get_backend().get_default_seat()
        .create_virtual_device(Clutter.InputDeviceType.POINTER_DEVICE);
    pointer.notify_absolute_motion(GLib.get_monotonic_time(), x, y);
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

async function waitFor(what, condition) {
    for (let i = 0; i < 100; i++) {
        if (condition())
            return;
        await Scripting.sleep(50);
    }
    throw new Error(`timed out waiting for ${what}`);
}

// Fills `result` as it goes, so a failure leaves what was measured.
async function sample(name, preview, trigger, result) {
    Object.assign(result, {name, transitions: [], samples: [], settled: null});
    armed = {held: [], ms: 0};
    trigger();
    await waitFor(`${name}: a transition`, () => armed.held.length > 0);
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
    const controls = () => Main.overview._overview.controls;
    try {
        enter('fixture');
        await Scripting.disableHelperAutoExit();
        // GNOME opens the overview at startup, with its own animation.
        Main.overview.hide();
        await Scripting.sleep(2000);
        move(...AWAY);
        await Scripting.createTestWindow({width: 640, height: 480});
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
        const [x, y] = preview.window_container.get_transformed_position();
        const [width, height] = preview.window_container.get_transformed_size();
        for (const [name, target] of [
            ['hover-enter', [x + width / 2, y + height / 2]],
            ['hover-leave', AWAY],
        ]) {
            enter(name);
            const result = {};
            reference.directions.push(result);
            await sample(name, preview, () => move(...target), result);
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
