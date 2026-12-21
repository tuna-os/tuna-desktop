// GNOME 51 overview open/close reference for Tuna Desktop's P-AN-07 gate.
// Run as: gnome-shell --headless --virtual-monitor 1280x800 --automation-script overview-motion.js
// (scripts/tuna-gnome-reference --overview-motion). Writes
// OUT/overview-motion.json and OUT/overview-<open|close>-<ms>.png.
//
// The frozen-transition sampler of motion.js: every ease() GNOME issues
// while Main.overview.show()/hide() runs is paused at once, then seeked to
// the same exact delay (Clutter.Timeline.advance plus the transition's own
// new-frame handler) before each screenshot. At each delay the workspace
// card's rectangle, corner clip radius and box-shadow are read from the
// live actors and their computed style.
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
const DELAYS = [0, 25, 50, 100, 150, 200, 250];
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
        armed.held.push({
            target, name, transition,
            duration: transition.get_duration(),
            mode: MODES[transition.get_progress_mode()] ?? transition.get_progress_mode(),
        });
    }
}

const ease = Clutter.Actor.prototype.ease;
Clutter.Actor.prototype.ease = function (props) {
    const result = ease.call(this, props);
    if (armed)
        hold(this, Object.keys(props).filter(k => !EASE_PARAMS.has(k)).map(k => k.replaceAll('_', '-')));
    return result;
};
const easeProperty = Clutter.Actor.prototype.ease_property;
Clutter.Actor.prototype.ease_property = function (name, target, params) {
    const result = easeProperty.call(this, name, target, params);
    if (armed)
        hold(this, [name]);
    return result;
};
// The overview's state adjustment drives the workspace card's geometry.
if (St.Adjustment.prototype.ease) {
    const adjustmentEase = St.Adjustment.prototype.ease;
    St.Adjustment.prototype.ease = function (value, params) {
        const result = adjustmentEase.call(this, value, params);
        if (armed)
            hold(this, ['value']);
        return result;
    };
}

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
    for (const h of armed.held) {
        const at = Math.min(ms, h.duration);
        h.transition.advance(at);
        h.transition.emit('new-frame', at);
    }
    await paintTwice();
}

async function release() {
    for (const h of armed.held)
        h.transition.start();
    armed = null;
    await Scripting.sleep(1200);
}

// ---- Records ---------------------------------------------------------------
function find(actor, test) {
    if (test(actor))
        return actor;
    for (const child of actor.get_children()) {
        const found = find(child, test);
        if (found)
            return found;
    }
    return null;
}

const card = () => find(global.stage, a => a instanceof St.Widget && a.mapped &&
    a.has_style_class_name('workspace-background'));

function shadow(node) {
    const s = node.get_box_shadow();
    if (!s)
        return null;
    const [r, g, b, a] = [s.color.red, s.color.green, s.color.blue, s.color.alpha];
    return {x: s.xoffset, y: s.yoffset, blur: s.blur, spread: s.spread, inset: s.inset, color: [r, g, b, a]};
}

function record() {
    const overview = {visible: Main.overview.visible, animation_progress: Main.overview._overview?.controls
        ?._stateAdjustment?.value ?? null};
    const actor = card();
    if (!actor)
        return {card: null, overview};
    const node = actor.get_theme_node();
    const [x, y] = actor.get_transformed_position();
    const [w, h] = actor.get_transformed_size();
    // The card clips its wallpaper with a rounded clip; the style's
    // border-radius is what the clip follows.
    const clip = actor._bgManager?.backgroundActor?.content?.rounded_clip_radius ?? null;
    return {
        card: {
            class: actor.style_class,
            rect: [x, y, w, h],
            opacity: actor.opacity,
            scale: [actor.scale_x, actor.scale_y],
            corner_radius: [0, 1, 2, 3].map(c => node.get_border_radius(c)),
            clip_radius: clip,
            box_shadow: shadow(node),
        },
        overview,
    };
}

async function screenshot(name) {
    const file = Gio.File.new_for_path(`${OUT}/${name}.png`);
    const stream = file.replace(null, false, Gio.FileCreateFlags.NONE, null);
    await new Shell.Screenshot().screenshot(false, stream);
    stream.close(null);
    return `${name}.png`;
}

const reference = {
    gnome_shell: Config.PACKAGE_VERSION,
    monitor: GLib.getenv('GREF_SIZE') ?? '1280x800',
    transitions: {},
    samples: {open: [], close: []},
    settled: {},
};
const save = () => GLib.file_set_contents(`${OUT}/overview-motion.json`, JSON.stringify(reference, null, 1));

async function direction(name, trigger) {
    armed = {held: []};
    trigger();
    for (let i = 0; i < 40 && armed.held.length === 0; i++)
        await Scripting.sleep(50);
    if (armed.held.length === 0)
        throw new Error(`GREF overview ${name}: GNOME started no transition`);
    await Scripting.sleep(150); // companions GNOME issues a moment later
    reference.transitions[name] = armed.held.map(h => ({
        target: h.target.constructor.$gtype.name, property: h.name,
        duration_ms: h.duration, mode: h.mode,
    }));
    for (const ms of DELAYS) {
        await seek(ms);
        const png = await screenshot(`overview-${name}-${String(ms).padStart(4, '0')}`);
        reference.samples[name].push({t_ms: ms, png, ...record()});
    }
    await release();
    reference.settled[name] = {png: await screenshot(`overview-${name}-settled`), ...record()};
    print(`GREF overview ${name}: ${DELAYS.length} samples`);
    save();
}

export async function run() {
    await Scripting.disableHelperAutoExit();
    Main.overview.hide();
    await Scripting.sleep(2000);
    await direction('open', () => Main.overview.show());
    await direction('close', () => Main.overview.hide());
    save();
    print('GREF overview motion done');
}
