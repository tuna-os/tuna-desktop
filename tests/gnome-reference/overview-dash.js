// GNOME 51 overview dash reference for Tuna Desktop's P-AN-07 row.
// Run as: gnome-shell --headless --virtual-monitor 1280x800 --automation-script overview-dash.js
// (scripts/tuna-gnome-reference --overview-dash). Writes
// OUT/overview-dash.json and OUT/overview-<direction>-<ms|settled>.png.
//
// The frozen-transition sampler of overview-drag.js, with a virtual pointer. In
// the settled window picker, dash-add starts an app that is not a favorite and
// dash-remove quits it; label-show moves the pointer onto the first favorite and
// label-hide moves it away; where the pointer starts no fade, the item's hover
// is set instead and the direction records input 'signal'. Then placeholder-show
// drags the first favorite's icon over the third's place and placeholder-hide
// moves it off the dash, the button held. It is released over the wallpaper,
// also after an error, so the favorites stay as they were.
//
// Sources relied on, gnome-shell tag 51.0, js/ui/dash.js:
//   Dash._redisplay: the dash lists the favorites, then the other running apps.
//     With the overview visible and not animating, an added item is shown with
//     show(true) and a removed one with animateOutAndDestroy().
//   DashItemContainer._init, show: an item starts at scale 0 and opacity 0 and
//     eases scale-x, scale-y and opacity to 1 and 255 over DASH_ANIMATION_TIME
//     (200 ms) EASE_OUT_QUAD. Its preferred size follows its scale, so the
//     neighbouring items move.
//   DashItemContainer.animateOutAndDestroy: hides the label, eases the same
//     three back over 200 ms EASE_OUT_QUAD, then destroys the item.
//   Dash._syncLabel: a hovered item's label shows after DASH_ITEM_HOVER_TIMEOUT
//     (300 ms) and hides at once when the pointer leaves.
//   DashItemContainer.showLabel, hideLabel: the label's opacity eases to 255
//     over DASH_ITEM_LABEL_SHOW_TIME (150 ms) and to 0 over
//     DASH_ITEM_LABEL_HIDE_TIME (100 ms), both EASE_OUT_QUAD.
//   Dash.handleDragOver: over a slot other than the dragged favorite's own or the
//     one after it, a DragPlaceholderItem (a DashItemContainer, kept in
//     _dragPlaceholder) is inserted there and shown; moved again it is recreated
//     without the animation, so the pointer jumps to the slot.
//   Dash._onItemDragMotion, _clearDragPlaceholder: off the dash's box the
//     placeholder is animated out and destroyed.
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
// scripts/tuna-overview-dash-reference expects these times and names.
const ITEM_TIMES = [0, 50, 100, 125, 150, 200];
const SHOW_TIMES = [0, 25, 50, 75, 100, 125, 150];
const HIDE_TIMES = [0, 25, 50, 75, 100];
// Left of the dash, on no hot corner.
const AWAY = [20, 700];
// Installed in the reference image, so the dash always has these three.
const FAVORITES = ['org.gnome.Nautilus.desktop', 'org.gnome.Calculator.desktop',
    'org.gnome.TextEditor.desktop'];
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

// ---- Input -------------------------------------------------------------------
let pointer = null;
let pressed = false;

async function move(x, y) {
    pointer ??= global.stage.context.get_backend().get_default_seat()
        .create_virtual_device(Clutter.InputDeviceType.POINTER_DEVICE);
    // A 1 px nudge first, so the target is a motion within the actor under it.
    for (const at of [x - 1, x]) {
        pointer.notify_absolute_motion(GLib.get_monotonic_time(), at, y);
        await Scripting.sleep(20);
        await paintTwice();
    }
}

async function button(down) {
    pointer.notify_button(GLib.get_monotonic_time(), Clutter.BUTTON_PRIMARY,
        down ? Clutter.ButtonState.PRESSED : Clutter.ButtonState.RELEASED);
    pressed = down;
    await Scripting.sleep(20);
    await paintTwice();
}

// Ends a drag over the wallpaper, where nothing accepts the icon.
async function drop() {
    if (!pressed)
        return;
    await move(...AWAY);
    await button(false);
}

// ---- Records ---------------------------------------------------------------
const controls = () => Main.overview._overview.controls;
const dash = () => controls().dash;
const items = () => dash()._box.get_children();

// opacity is the actor's own; paint_opacity includes its ancestors'.
const measure = actor => ({
    visible: actor.visible,
    opacity: actor.opacity,
    paint_opacity: actor.get_paint_opacity(),
    rect: [...actor.get_transformed_position(), ...actor.get_transformed_size()],
});

// The separator is the one child of the dash's box without an app.
const itemName = item => item.child?._delegate?.app?.get_id() ?? 'separator';

// The sampled item or placeholder (null once destroyed) or label, and where the
// others are.
function record(part, actor) {
    const neighbours = {};
    for (const other of [...items(), dash()._showAppsIcon]) {
        if (part !== 'label' && other === actor)
            continue;
        const name = other === dash()._showAppsIcon ? 'show-apps' : itemName(other);
        neighbours[name] = measure(other).rect;
    }
    let found = null;
    if (part === 'label')
        found = measure(actor);
    else if (items().includes(actor))
        found = {...measure(actor), scale_x: actor.scale_x, scale_y: actor.scale_y};
    return {icon_size: dash().iconSize, [part]: found, neighbours};
}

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

// What explains a hover that started no label fade.
function diagnose(item) {
    const [x, y] = global.get_pointer();
    const {child, label} = item;
    return {
        pointer: [x, y],
        picked: global.stage.get_actor_at_pos(Clutter.PickMode.REACTIVE, x, y)?.constructor.$gtype.name ?? null,
        hover: child.hover,
        track_hover: child.track_hover,
        should_show_tooltip: child.shouldShowTooltip?.() ?? null,
        label: {visible: label.visible, opacity: label.opacity},
        animations_enabled: St.Settings.get().enable_animations,
    };
}

// Move the pointer to `target`; where the label then does not fade, set the
// item's hover as the pointer would, so that Dash._syncLabel runs.
async function hover(name, item, target, hovering, result) {
    const {label} = item;
    // hideLabel keeps the label visible until its fade ends.
    const started = () => label.visible && !!label.get_transition('opacity');
    result.input = 'pointer';
    await move(...target);
    // 3 s: label-show first waits out GNOME's 300 ms hover timeout.
    if (await poll(started, 60))
        return label;
    result.input = 'signal';
    item.child.set_hover(hovering);
    if (!await poll(started, 60)) {
        result.diagnostics = diagnose(item);
        throw new Error(`timed out waiting for ${name}: the label's fade; ${JSON.stringify(result.diagnostics)}`);
    }
    return label;
}

// What explains a drag that made no placeholder, or one without a transition.
function diagnoseDrag(begun) {
    const [x, y] = global.get_pointer();
    return {
        pointer: [x, y],
        picked: global.stage.get_actor_at_pos(Clutter.PickMode.REACTIVE, x, y)?.constructor.$gtype.name ?? null,
        drag_begun: begun,
        placeholder: !!dash()._dragPlaceholder,
        placeholder_pos: dash()._dragPlaceholderPos ?? null,
        items: items().map(item => ({name: itemName(item), rect: measure(item).rect})),
        eases: armed.eases.map(({type, properties}) => ({type, properties})),
    };
}

// Press the first favorite, pass the drag threshold on its own icon, then jump to
// the third's place; returns the placeholder GNOME makes there.
async function dragToSlot(result) {
    const centre = item => {
        const [x, y] = item.get_transformed_position();
        const [width, height] = item.get_transformed_size();
        return [x + width / 2, y + height / 2];
    };
    const [start, target] = [centre(items()[0]), centre(items()[2])];
    let begun = false;
    const id = Main.overview.connect('item-drag-begin', () => (begun = true));
    const failed = what => {
        result.diagnostics = diagnoseDrag(begun);
        return new Error(`placeholder-show: timed out waiting for ${what}; ${JSON.stringify(result.diagnostics)}`);
    };
    try {
        await move(...start);
        await button(true);
        for (let step = 1; step <= 3; step++)
            await move(start[0] + 10 * step, start[1]);
        if (!await poll(() => begun, 100))
            throw failed('the item\'s drag to begin');
        await move(...target);
        if (!await poll(() => dash()._dragPlaceholder, 100))
            throw failed('the drag placeholder');
        result.diagnostics = diagnoseDrag(begun);
        return dash()._dragPlaceholder;
    } finally {
        Main.overview.disconnect(id);
    }
}

// ---- Fixture ---------------------------------------------------------------
const clients = [];
// Starts the app that is added to the dash; returns how to quit it.
function spawnClient() {
    const command = `${GLib.get_tmp_dir()}/gref-dash-command.json`;
    GLib.file_set_contents(command, JSON.stringify({action: 'none', generation: 0}));
    const launcher = new Gio.SubprocessLauncher({flags: Gio.SubprocessFlags.NONE});
    launcher.setenv('TUNA_LIFECYCLE_COMMAND', command, true);
    launcher.setenv('GDK_BACKEND', 'wayland', true);
    clients.push(launcher.spawnv(['/usr/bin/python3', '/proof-lib/tuna-window-lifecycle-client.py']));
    return () => GLib.file_set_contents(command, JSON.stringify({action: 'close', generation: 1}));
}

// ---- Directions --------------------------------------------------------------
// Fills `result` as it goes, so a failure leaves what was measured. `trigger`
// returns the actor to sample once GNOME has issued its transitions; it may add
// to `result`.
async function sample({name, part, properties, times, trigger}, result) {
    Object.assign(result, {name, transitions: [], samples: [], settled: null});
    armed = {held: [], eases: [], ms: 0};
    const actor = await trigger(result);
    await Scripting.sleep(150); // companions GNOME issues a moment later
    armed.held = armed.held.filter(attached);
    const {held} = armed;
    result.transitions = held.map(h => ({
        part: h.target === actor ? part : 'other',
        target: h.type, property: h.name,
        duration_ms: h.duration, mode: h.mode, delay_ms: h.delay,
        // When GNOME issued it, in the sampled time.
        since_ms: h.since,
    }));
    // Never a guess: without GNOME's own transition there is nothing to sample.
    for (const property of properties) {
        if (!held.some(h => h.target === actor && h.name === property)) {
            const why = result.diagnostics ? `; ${JSON.stringify(result.diagnostics)}` : '';
            throw new Error(`${name}: GNOME ran no ${property} transition of ${part}${why}`);
        }
    }
    for (const ms of times) {
        await seek(ms);
        const png = await screenshot(`overview-${name}-${String(ms).padStart(4, '0')}`);
        result.samples.push({t_ms: ms, png, ...record(part, actor)});
    }
    await release();
    result.settled = {png: await screenshot(`overview-${name}-settled`), ...record(part, actor)};
}

export async function run() {
    let stage = null;
    const enter = name => {
        stage = name;
        // stdout may still be buffered when the session is killed.
        print(`GREF overview dash stage ${name}`);
        printerr(`GREF overview dash stage ${name}`);
    };
    const reference = {
        gnome_shell: Config.PACKAGE_VERSION,
        monitor: GLib.getenv('GREF_SIZE') ?? '1280x800',
        directions: [],
    };
    const save = () => GLib.file_set_contents(`${OUT}/overview-dash.json`, JSON.stringify(reference, null, 1));
    try {
        enter('fixture');
        await Scripting.disableHelperAutoExit();
        // GNOME opens the overview at startup, with its own animation.
        Main.overview.hide();
        await Scripting.sleep(2000);
        new Gio.Settings({schema_id: 'org.gnome.shell'}).set_strv('favorite-apps', FAVORITES);
        await move(...AWAY);
        Main.overview.show();
        await waitFor('the overview to open', () => Main.overview.visible &&
            !Main.overview.animationInProgress && controls()._stateAdjustment.value === 1);
        await Scripting.sleep(1500);

        let added = null;
        let quit = null;
        let hovered = null;
        let placeholder = null;
        const directions = [
            {name: 'dash-add', part: 'item', properties: ['scale-x', 'scale-y', 'opacity'],
                times: ITEM_TIMES, trigger: async () => {
                    const before = new Set(items());
                    quit = spawnClient();
                    const isNew = item => !before.has(item) && item.child?._delegate?.app;
                    await waitFor('the app\'s dash item', () => items().some(isNew));
                    added = items().find(isNew);
                    return added;
                }},
            {name: 'dash-remove', part: 'item', properties: ['scale-x', 'scale-y', 'opacity'],
                times: ITEM_TIMES, trigger: async () => {
                    quit();
                    await waitFor('the item to leave', () => added.get_transition('scale-x'));
                    return added;
                }},
            {name: 'label-show', part: 'label', properties: ['opacity'],
                times: SHOW_TIMES, trigger: async result => {
                    hovered = items()[0];
                    const [x, y] = hovered.get_transformed_position();
                    const [width, height] = hovered.get_transformed_size();
                    return hover('label-show', hovered, [x + width / 2, y + height / 2], true, result);
                }},
            {name: 'label-hide', part: 'label', properties: ['opacity'],
                times: HIDE_TIMES, trigger: async result =>
                    hover('label-hide', hovered, AWAY, false, result)},
            {name: 'placeholder-show', part: 'placeholder', properties: ['scale-x', 'scale-y', 'opacity'],
                times: ITEM_TIMES, trigger: async result => (placeholder = await dragToSlot(result))},
            {name: 'placeholder-hide', part: 'placeholder', properties: ['scale-x', 'scale-y', 'opacity'],
                times: ITEM_TIMES, trigger: async result => {
                    await move(...AWAY);
                    const left = await poll(() => placeholder.get_transition('scale-x'), 100);
                    result.diagnostics = diagnoseDrag(true);
                    if (!left) {
                        throw new Error('placeholder-hide: timed out waiting for the placeholder to leave; ' +
                            JSON.stringify(result.diagnostics));
                    }
                    return placeholder;
                }},
        ];
        for (const direction of directions) {
            enter(direction.name);
            const result = {};
            reference.directions.push(result);
            await sample(direction, result);
        }
        await drop();
        save();
        print('GREF overview dash done');
    } catch (error) {
        armed = null;
        reference.error = String(error?.message ?? error);
        reference.stage = stage;
        printerr(`GREF overview dash error: ${reference.error}`);
        printerr(error?.stack ?? new Error(reference.error).stack);
        save();
        throw error;
    } finally {
        await drop();
        for (const client of clients) {
            if (!client.get_if_exited())
                client.force_exit();
        }
    }
}
