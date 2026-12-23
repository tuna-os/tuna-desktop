// GNOME 51 hover-click pie timer and click-type chooser, for P-A11Y-07.
// Run as: gnome-shell --headless --virtual-monitor 1280x800 --automation-script pointer-a11y.js
// (scripts/tuna-gnome-reference --pointer-a11y). Writes OUT/pointer-a11y.json
// and OUT/pointer-a11y-*.png. A capture that fails writes only its stage and
// error there.
//
// The frozen-transition sampler of workspace-motion.js, on the pie alone:
// each ease() GNOME issues on it is paused at once, then seeked to the same
// exact time (Clutter.Timeline.advance plus the transition's own new-frame
// handler) before each screenshot. The success zoom is GNOME's own reaction to
// the released timeout, frozen and sampled the same way.
//
// The pointer is a virtual device resting on the empty desktop, so Clutter's
// own dwell starts the timeout. If Clutter starts none, the script emits the
// seat signal pointerA11yTimeout.js listens for; `input` says which happened.
//
// Sources relied on, tag 51.0:
//   gnome-shell js/ui/pointerA11yTimeout.js: PieTimer (style class pie-timer,
//     child of Main.uiGroup) eases opacity and angle from
//     ptr-a11y-timeout-started (type, delay), then scale-x, scale-y and
//     opacity when angle completes, and destroys itself.
//   gnome-shell data/theme/gnome-shell-sass/widgets/_a11y.scss: the pie's
//     -pie-border-width, -pie-border-color and -pie-background-color.
//   gnome-shell js/ui/status/dwellClick.js, js/ui/popupMenu.js: the panel's
//     dwellClick indicator, its _icon and its PopupImageMenuItem rows.
//   mutter clutter/clutter/clutter-input-pointer-a11y.c: a dwell starts after
//     100 ms of rest; click type NONE ends it without a button event.
import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Shell from 'gi://Shell';
import * as BoxPointer from 'resource:///org/gnome/shell/ui/boxpointer.js';
import * as Config from 'resource:///org/gnome/shell/misc/config.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as Scripting from 'resource:///org/gnome/shell/ui/scripting.js';

Gio._promisify(Shell.Screenshot.prototype, 'screenshot');

const OUT = GLib.getenv('GREF_OUT') ?? '/out';
const FRACTIONS = [0, 0.25, 0.5, 0.75, 1];
const DWELL_MS = 2000;
const CORNER = 10;
const EASE_PARAMS = new Set(['duration', 'mode', 'delay', 'repeatCount',
    'autoReverse', 'animationRequired', 'onComplete', 'onStopped']);
const MODES = Object.fromEntries(Object.entries(Clutter.AnimationMode)
    .filter(([k, v]) => typeof v === 'number' && k === k.toUpperCase())
    .map(([k, v]) => [v, k]));

function need(value, what) {
    if (value === null || value === undefined)
        throw new Error(`${what} is missing`);
    return value;
}

async function waitFor(what, ready, ms) {
    for (let waited = 0; waited < ms; waited += 50) {
        if (ready())
            return;
        await Scripting.sleep(50);
    }
    throw new Error(`timed out waiting for ${what}`);
}

// ---- Frozen-transition sampler -------------------------------------------
let armed = null; // the transitions held in the phase being sampled

function hold(target, names) {
    if (!armed || !target.has_style_class_name?.('pie-timer'))
        return;
    for (const name of names) {
        const transition = target.get_transition(name);
        if (!transition || armed.some(h => h.transition === transition))
            continue;
        transition.pause();
        armed.push({
            target, name, transition,
            duration: transition.get_duration(),
            mode: MODES[transition.get_progress_mode()] ?? transition.get_progress_mode(),
        });
    }
}

const ease = Clutter.Actor.prototype.ease;
Clutter.Actor.prototype.ease = function (props) {
    const names = Object.keys(props).filter(k => !EASE_PARAMS.has(k)).map(k => k.replaceAll('_', '-'));
    const result = ease.call(this, props);
    hold(this, names);
    return result;
};
const easeProperty = Clutter.Actor.prototype.ease_property;
Clutter.Actor.prototype.ease_property = function (name, target, params) {
    const result = easeProperty.call(this, name, target, params);
    hold(this, [name]);
    return result;
};

const holds = name => armed.some(h => h.name === name);
const phaseDuration = held => Math.max(...held.map(h => h.duration));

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

// Move every held transition to this fraction of the phase; returns its time.
async function seek(fraction) {
    const ms = Math.round(fraction * phaseDuration(armed));
    for (const h of armed) {
        const at = Math.min(ms, h.duration);
        h.transition.advance(at);
        h.transition.emit('new-frame', at);
    }
    await paintTwice();
    return ms;
}

// Let the held transitions run on. With `next`, hold what GNOME eases then.
function release(next = null) {
    const held = armed;
    armed = next;
    for (const h of held)
        h.transition.start();
}

// ---- Records ---------------------------------------------------------------
function rect(actor) {
    return [...actor.get_transformed_position(), ...actor.get_transformed_size()];
}

function recordPie(pie) {
    return {
        x: pie.x, y: pie.y, width: pie.width, height: pie.height,
        pivot: pie.get_pivot_point(), rect: rect(pie),
        opacity: pie.opacity, scale_x: pie.scale_x, scale_y: pie.scale_y, angle: pie.angle,
    };
}

function recordStyle(pie) {
    const node = pie.get_theme_node();
    const lookup = (kind, name) => {
        const [found, value] = node[`lookup_${kind}`](name, false);
        return need(found ? value : null, `the pie's ${name}`);
    };
    return {
        border_width: lookup('length', '-pie-border-width'),
        border_color: lookup('color', '-pie-border-color').to_string(),
        background_color: lookup('color', '-pie-background-color').to_string(),
    };
}

async function screenshot(name) {
    const file = Gio.File.new_for_path(`${OUT}/${name}.png`);
    const stream = file.replace(null, false, Gio.FileCreateFlags.NONE, null);
    await new Shell.Screenshot().screenshot(false, stream);
    stream.close(null);
    return `${name}.png`;
}

async function samplePhase(name, pie) {
    const samples = [];
    for (const fraction of FRACTIONS) {
        const ms = await seek(fraction);
        const png = await screenshot(`pointer-a11y-${name}-${String(fraction * 100).padStart(3, '0')}`);
        samples.push({fraction, t_ms: ms, png, ...recordPie(pie)});
    }
    return {
        duration_ms: phaseDuration(armed),
        transitions: armed.map(h => ({property: h.name, duration_ms: h.duration, mode: h.mode})),
        samples,
    };
}

// ---- Input -----------------------------------------------------------------
const seat = global.stage.context.get_backend().get_default_seat();
let pointer = null;

async function rest(x, y) {
    pointer ??= seat.create_virtual_device(Clutter.InputDeviceType.POINTER_DEVICE);
    // Two motions, so there is one even if the pointer is already there.
    for (const nudge of [1, 0]) {
        pointer.notify_absolute_motion(GLib.get_monotonic_time(), x + nudge, y + nudge);
        await Scripting.sleep(20);
    }
}

// Rest the pointer at a point and hold the pie GNOME starts there at time 0.
async function startDwell(x, y) {
    let started = false;
    const id = seat.connect('ptr-a11y-timeout-started', () => (started = true));
    armed = [];
    await rest(x, y);
    for (let i = 0; i < 60 && !started; i++)
        await Scripting.sleep(50);
    seat.disconnect(id);
    const input = started ? 'pointer' : 'signal';
    const [px, py] = global.get_pointer();
    if (Math.abs(px - x) > 1 || Math.abs(py - y) > 1)
        throw new Error(`the pointer is at ${px},${py}, not ${x},${y}`);
    if (!started)
        seat.emit('ptr-a11y-timeout-started', Clutter.PointerA11yTimeoutType.DWELL, DWELL_MS);
    if (!holds('angle') || !holds('opacity'))
        throw new Error(`the pie-timer opacity and angle transitions are missing (${input} input)`);
    const pie = armed[0].target;
    const state = {input, pointer: [px, py], pie, gone: false};
    pie.connect('destroy', () => (state.gone = true));
    progress(`GREF pointer a11y dwell at ${px},${py} input=${input}`);
    return state;
}

// ---- Chooser ---------------------------------------------------------------
async function recordChooser() {
    const button = need(Main.panel.statusArea.dwellClick, 'the panel dwellClick indicator');
    await waitFor('the dwellClick indicator to show', () => button.mapped, 2000);
    const menu = need(button.menu, 'the dwellClick menu');
    menu.open(BoxPointer.PopupAnimation.NONE);
    await waitFor('the dwellClick menu to open', () => menu.isOpen && menu.actor.mapped, 2000);
    await Scripting.sleep(500);
    const icon = need(button._icon, 'the dwellClick icon');
    const rows = menu._getMenuItems().map((item, i) => {
        const label = need(item.label, `the label of dwellClick row ${i}`);
        const rowIcon = need(item._icon, `the icon of dwellClick row ${i}`);
        return {
            label: label.text, icon: need(rowIcon.icon_name, `the icon name of dwellClick row ${i}`),
            rect: rect(item), label_rect: rect(label), icon_rect: rect(rowIcon),
        };
    });
    if (rows.length === 0)
        throw new Error('the dwellClick menu rows are missing');
    return {
        button: {
            icon: need(icon.icon_name, 'the dwellClick icon name'),
            accessible_name: need(button.accessible_name, 'the dwellClick accessible name'),
            rect: rect(button), icon_rect: rect(icon),
        },
        menu_rect: rect(menu.box),
        rows,
        png: await screenshot('pointer-a11y-chooser'),
    };
}

// Progress goes to stderr too: stdout may still be buffered when the session
// is killed, and the failure summary reads these lines from the log.
function progress(line) {
    print(line);
    printerr(line);
}

// Put the session back to rest, so GNOME Shell terminates without a live dwell
// timer or menu grab. Safe after a setup that failed part-way: every step runs,
// and an error is only logged, never replacing the capture's own result.
async function cleanUp() {
    const steps = [
        () => {
            const menu = Main.panel.statusArea.dwellClick?.menu;
            if (menu?.isOpen)
                menu.close(BoxPointer.PopupAnimation.NONE);
        },
        () => {
            const settings = new Gio.Settings({schema_id: 'org.gnome.desktop.a11y.mouse'});
            for (const key of ['dwell-click-enabled', 'dwell-mode', 'dwell-time'])
                settings.reset(key);
        },
        () => {
            armed = null;
            pointer = null;
        },
        () => Scripting.sleep(500),
    ];
    for (const step of steps) {
        try {
            await step();
        } catch (error) {
            printerr(`GREF pointer a11y cleanup error: ${error?.message ?? error}`);
        }
    }
}

export async function run() {
    let stage = null;
    const enter = name => {
        stage = name;
        progress(`GREF pointer a11y stage ${name}`);
    };
    const save = record => GLib.file_set_contents(`${OUT}/pointer-a11y.json`, JSON.stringify(record, null, 1));
    try {
        enter('fixture');
        await Scripting.disableHelperAutoExit();
        Main.overview.hide();
        await Scripting.sleep(2000);
        if (Main.overview.visible)
            throw new Error('the overview is still open');
        const settings = new Gio.Settings({schema_id: 'org.gnome.desktop.a11y.mouse'});
        settings.set_string('dwell-mode', 'window');
        settings.set_double('dwell-time', DWELL_MS / 1000);
        settings.set_boolean('dwell-click-enabled', true);
        await Scripting.sleep(500);
        // The dwells run their full time but press nothing: the corner one
        // would otherwise click Activities while it is being sampled.
        seat.set_pointer_a11y_dwell_click_type(Clutter.PointerA11yDwellClickType.NONE);
        const monitor = need(Main.layoutManager.primaryMonitor, 'the primary monitor');
        const centre = [Math.round(monitor.width / 2), Math.round(monitor.height / 2)];

        enter('timeout');
        const dwell = await startDwell(...centre);
        const style = recordStyle(dwell.pie);
        const timeout = await samplePhase('timeout', dwell.pie);

        enter('success');
        release([]);
        await waitFor('the success zoom', () => holds('scale-x'), 2000);
        const success = await samplePhase('success', dwell.pie);
        release();
        await waitFor('the pie to go after its zoom', () => dwell.gone, 2000);
        // Clutter's own timer may still run; let it end before the next dwell.
        await Scripting.sleep(DWELL_MS + 500);

        enter('corner');
        const near = await startDwell(CORNER, CORNER);
        const fraction = 0.5;
        const ms = await seek(fraction);
        const corner = {
            input: near.input, pointer: near.pointer, fraction, t_ms: ms,
            png: await screenshot('pointer-a11y-corner'), ...recordPie(near.pie),
        };
        release();
        await waitFor('the corner pie to go', () => near.gone, DWELL_MS + 2000);
        await Scripting.sleep(DWELL_MS + 500);

        enter('chooser');
        // Off the panel, and past the dwell that starts, so no pie is in the frame.
        await rest(...centre);
        await Scripting.sleep(DWELL_MS + 1500);
        seat.set_pointer_a11y_dwell_click_type(Clutter.PointerA11yDwellClickType.PRIMARY);
        const chooser = await recordChooser();

        save({
            gnome_shell: Config.PACKAGE_VERSION,
            monitor: `${monitor.width}x${monitor.height}`,
            accent_color: new Gio.Settings({schema_id: 'org.gnome.desktop.interface'}).get_string('accent-color'),
            dwell_time_ms: DWELL_MS,
            pie: {input: dwell.input, pointer: dwell.pointer, style, timeout, success},
            corner,
            chooser,
        });
        progress('GREF pointer a11y done');
    } catch (error) {
        const message = String(error?.message ?? error);
        printerr(`GREF pointer a11y error: ${message}`);
        printerr(error?.stack ?? new Error(message).stack);
        save({gnome_shell: Config.PACKAGE_VERSION, stage, error: message});
        throw error;
    } finally {
        await cleanUp();
    }
}
