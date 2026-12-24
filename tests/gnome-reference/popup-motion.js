// GNOME 51 popup reference for Tuna Desktop's P-AN-09 gates, beside
// transient-motion.js, whose committed reference pins that script's sha256.
// Run as: gnome-shell --headless --virtual-monitor 1280x800 --automation-script popup-motion.js
// (scripts/tuna-gnome-reference --popup-motion). Writes OUT/popup-motion.json
// and OUT/popup-<family>-<ms>.png.
//
// Families, all with full motion: a quick-settings submenu opening and closing,
// with the dim on the rest of the menu, and Alt+Tab's thumbnail strip fading in
// and its popup fading out. GNOME's own code starts and times each one; this
// script only pauses, seeks and reads, and never sets an animated value.
//
// The headless session has no quick toggle that is sure to have a submenu, so
// the script adds its own GNOME QuickMenuToggle, as an extension would, and
// opens its menu through GNOME's API. Alt+Tab is held and released on a virtual
// keyboard, over two test windows of GNOME's perf helper, which make one app
// with two windows.
//
// The frozen-transition sampler of transient-motion.js, with one addition: a
// submenu moves in two steps, and GNOME issues the second only when the first
// completes. At the first step's end the sampler lets that one transition
// finish and freezes what GNOME starts then, on the same timeline; the others
// (the dim) stay frozen throughout.
//
// A family that fails is recorded with its error and the next one still runs;
// the first failure also becomes the capture's `stage` and `error`.
//
// Sources relied on, gnome-shell tag 51.0 (js/ui/):
//   quickSettings.js: QuickToggleMenu.open eases the height of its actor, then
//     the opacity of its box, 200 ms each (half POPUP_ANIMATION_TIME), and close
//     eases them in the other order; QuickSettingsMenu._setDimmed eases the
//     'dim' effect of the menu's _boxPointer over 400 ms.
//   panel.js: QuickSettings.addExternalIndicator.
//   altTab.js: AppSwitcherPopup opens the thumbnails of an app with more than
//     one window 500 ms after selecting it, and _createThumbnails fades them in
//     over 100 ms.
//   switcherPopup.js: releasing the modifier calls fadeAndDestroy, which fades
//     the popup out over 100 ms.
import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Shell from 'gi://Shell';
import St from 'gi://St';
import * as Config from 'resource:///org/gnome/shell/misc/config.js';
import * as AltTab from 'resource:///org/gnome/shell/ui/altTab.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as QuickSettings from 'resource:///org/gnome/shell/ui/quickSettings.js';
import * as Scripting from 'resource:///org/gnome/shell/ui/scripting.js';

Gio._promisify(Shell.Screenshot.prototype, 'screenshot');

const OUT = GLib.getenv('GREF_OUT') ?? '/out';
// scripts/tuna-popup-motion-reference expects these families and times.
const SUBMENU_DELAYS = [0, 50, 100, 150, 200, 250, 300, 350, 400]; // both steps and the dim
const FADE_DELAYS = [0, 25, 50, 75, 100];

const EASE_PARAMS = new Set(['duration', 'mode', 'delay', 'repeatCount',
    'autoReverse', 'animationRequired', 'onComplete', 'onStopped']);
const MODES = Object.fromEntries(Object.entries(Clutter.AnimationMode)
    .filter(([k, v]) => typeof v === 'number' && k === k.toUpperCase())
    .map(([k, v]) => [v, k]));

// ---- Frozen-transition sampler -------------------------------------------
let armed = null;
let clock = 0; // the family time at which GNOME issues what is held now

function hold(target, names) {
    for (const name of names) {
        const transition = target.get_transition(name);
        if (!transition || armed.some(h => h.transition === transition))
            continue;
        // Also cancels a delay that is still running.
        transition.pause();
        armed.push({
            target, name, transition,
            start: clock,
            done: false,
            duration: transition.get_duration(),
            delay: transition.get_delay(),
            mode: MODES[transition.get_progress_mode()] ?? String(transition.get_progress_mode()),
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
const adjustmentEase = St.Adjustment.prototype.ease;
St.Adjustment.prototype.ease = function (value, params) {
    const result = adjustmentEase.call(this, value, params);
    if (armed)
        hold(this, ['value']);
    return result;
};

const heldOn = (actor, name) => armed.find(h => !h.done && h.target === actor && h.name === name);
const endOf = h => h.start + h.delay + h.duration;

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
    for (const h of armed) {
        const since = ms - h.start - h.delay;
        if (h.done || since < 0)
            continue; // over, or GNOME has not touched the property yet
        const at = Math.min(since, h.duration);
        h.transition.advance(at);
        h.transition.emit('new-frame', at);
    }
    await paintTwice();
}

async function release() {
    const transitions = armed.filter(h => !h.done).map(h => h.transition);
    armed = null;
    clock = 0;
    // A delayed transition waits for its delay again.
    transitions.forEach(t => t.start());
    await Scripting.sleep(2000);
}

// Lets the first step's transition finish, so GNOME issues the second, which is
// held as starting where the first ended.
async function finishStep(lead, [actor, name]) {
    await seek(endOf(lead));
    lead.done = true;
    clock = endOf(lead);
    lead.transition.start();
    await waitFor('GNOME to start the second step', () => heldOn(actor, name));
}

// ---- Records ---------------------------------------------------------------
const reference = {
    gnome_shell: Config.PACKAGE_VERSION,
    monitor: GLib.getenv('GREF_SIZE') ?? '1280x800',
    families: {},
};
const save = () => GLib.file_set_contents(`${OUT}/popup-motion.json`, JSON.stringify(reference, null, 1));

// Progress goes to stderr too: stdout may still be buffered when the session
// is killed, and the failure summary reads these lines from the log.
function progress(line) {
    print(line);
    printerr(line);
}

async function screenshot(name) {
    const file = Gio.File.new_for_path(`${OUT}/${name}.png`);
    const stream = file.replace(null, false, Gio.FileCreateFlags.NONE, null);
    await new Shell.Screenshot().screenshot(false, stream);
    stream.close(null);
    return `${name}.png`;
}

// Where the actor is and how it is drawn; the position includes its
// translation.
function record(role, actor) {
    const entry = {
        opacity: actor.opacity,
        position: [actor.x + actor.translation_x, actor.y + actor.translation_y],
        size: [actor.width, actor.height],
    };
    // How dark the rest of the menu is: the brightness of its effect, 127 when not dimmed.
    if (role === 'menu')
        entry.dim = actor.get_effect('dim').brightness.red;
    return entry;
}

async function waitFor(what, condition) {
    for (let i = 0; i < 200; i++) {
        const value = condition();
        if (value)
            return value;
        await Scripting.sleep(100);
    }
    throw new Error(`timed out waiting for ${what}`);
}

// `trigger` makes GNOME start the family; `find` returns the family's actors by
// role once GNOME has started its transitions. `steps`, for a motion in two
// steps, names the transition of the first and of the second. Fills `family` as
// it goes, so a failure leaves what was measured.
async function sample(name, family, {delays, trigger, find, steps}) {
    armed = [];
    let roles = [];
    const note = () => (family.transitions = roles.flatMap(([role, actor]) =>
        armed.filter(h => h.target === actor).map(h => ({
            actor: role, property: h.name, start_ms: h.start,
            duration_ms: h.duration, delay_ms: h.delay, mode: h.mode,
        }))));
    try {
        await trigger();
        let actors;
        try {
            actors = await waitFor('GNOME to start the transition', find);
        } catch (error) {
            throw new Error(`${error.message}; it started ${armed.map(h => h.name).join() || 'none'}`);
        }
        await Scripting.sleep(150); // companions GNOME issues a moment later
        roles = Object.entries(actors);
        note();
        let [lead, next] = steps ? [heldOn(...steps[0]), steps[1]] : [];
        family.samples = [];
        for (const ms of delays) {
            if (lead && ms > endOf(lead)) {
                await finishStep(lead, next);
                lead = null;
                note();
            }
            await seek(ms);
            const png = await screenshot(`popup-${name}-${String(ms).padStart(4, '0')}`);
            family.samples.push({
                t_ms: ms, png,
                actors: Object.fromEntries(roles.map(([role, actor]) => [role, record(role, actor)])),
            });
        }
    } finally {
        await release();
    }
    family.settled_png = await screenshot(`popup-${name}-settled`);
}

// ---- Quick-settings submenu ------------------------------------------------
const quickSettings = () => Main.panel.statusArea.quickSettings;
let toggle = null;

// The quick-settings menu open, holding the script's own toggle.
async function ensureQuickSettings() {
    if (!toggle) {
        const indicator = new QuickSettings.SystemIndicator();
        toggle = new QuickSettings.QuickMenuToggle({title: 'Tuna reference', iconName: 'cog-wheel-symbolic'});
        toggle.menu.setHeader('cog-wheel-symbolic', 'Tuna reference');
        for (const label of ['First choice', 'Second choice', 'Third choice'])
            toggle.menu.addAction(label, () => {});
        indicator.quickSettingsItems.push(toggle);
        quickSettings().addExternalIndicator(indicator);
    }
    if (!quickSettings().menu.isOpen) {
        quickSettings().menu.open();
        await Scripting.sleep(1000);
    }
}

const submenuActors = () => ({
    submenu: toggle.menu.actor,
    content: toggle.menu.box,
    menu: quickSettings().menu._boxPointer,
});

async function submenuOpen(name, family) {
    family.trigger = 'QuickToggleMenu.open';
    await ensureQuickSettings();
    const {submenu, content} = submenuActors();
    await sample(name, family, {
        delays: SUBMENU_DELAYS,
        trigger: () => toggle.menu.open(),
        find: () => heldOn(submenu, 'height') && submenuActors(),
        steps: [[submenu, 'height'], [content, 'opacity']],
    });
}

async function submenuClose(name, family) {
    family.trigger = 'QuickToggleMenu.close';
    await ensureQuickSettings();
    if (!toggle.menu.isOpen) {
        toggle.menu.open();
        await waitFor('the submenu to open', () => toggle.menu.isOpen);
        await Scripting.sleep(1000);
    }
    const {submenu, content} = submenuActors();
    await sample(name, family, {
        delays: SUBMENU_DELAYS,
        trigger: () => toggle.menu.close(),
        find: () => heldOn(content, 'opacity') && submenuActors(),
        steps: [[content, 'opacity'], [submenu, 'height']],
    });
}

// ---- Alt+Tab ---------------------------------------------------------------
let keyboard = null;
let altHeld = false;
let windows = false;
let switcher = null;

function key(keyval, pressed) {
    keyboard ??= global.stage.context.get_backend().get_default_seat()
        .create_virtual_device(Clutter.InputDeviceType.KEYBOARD_DEVICE);
    keyboard.notify_keyval(GLib.get_monotonic_time(), keyval,
        pressed ? Clutter.KeyState.PRESSED : Clutter.KeyState.RELEASED);
}

const findSwitcher = () => Main.uiGroup.get_children().find(a => a instanceof AltTab.AppSwitcherPopup);

// Nothing else holding the keyboard, and one app with two windows.
async function ensureWindows() {
    if (quickSettings().menu.isOpen) {
        quickSettings().menu.close();
        await Scripting.sleep(1000);
    }
    if (windows)
        return;
    for (let i = 0; i < 2; i++)
        await Scripting.createTestWindow({width: 640, height: 480});
    await Scripting.waitTestWindows();
    await Scripting.sleep(1000);
    windows = true;
}

// Alt stays down; GNOME shows the popup, and later the thumbnails, by itself.
async function holdAltTab() {
    key(Clutter.KEY_Alt_L, true);
    altHeld = true;
    await Scripting.sleep(80);
    key(Clutter.KEY_Tab, true);
    await Scripting.sleep(80);
    key(Clutter.KEY_Tab, false);
}

function releaseAlt() {
    key(Clutter.KEY_Alt_L, false);
    altHeld = false;
}

async function thumbnailsIn(name, family) {
    family.trigger = 'Alt+Tab held over an app with two windows';
    await ensureWindows();
    await sample(name, family, {
        delays: FADE_DELAYS,
        trigger: holdAltTab,
        find: () => {
            const popup = findSwitcher();
            const thumbnails = popup?._thumbnails;
            return thumbnails && heldOn(thumbnails, 'opacity') && {popup, thumbnails};
        },
    });
}

async function popupOut(name, family) {
    family.trigger = 'Alt released';
    await ensureWindows();
    if (!altHeld)
        await holdAltTab();
    switcher = await waitFor('the switcher popup to show', () => {
        const popup = findSwitcher();
        return popup?.opacity === 255 && popup;
    });
    await Scripting.sleep(1000); // and its thumbnails, if it has any
    await sample(name, family, {
        delays: FADE_DELAYS,
        trigger: releaseAlt,
        find: () => heldOn(switcher, 'opacity') && {popup: switcher},
    });
}

const FAMILIES = {
    'quick-submenu-open': submenuOpen,
    'quick-submenu-close': submenuClose,
    'switcher-thumbnails-in': thumbnailsIn,
    'switcher-popup-out': popupOut,
};

export async function run() {
    let failure = null;
    const fail = (stage, error) => {
        const message = String(error?.message ?? error);
        printerr(`GREF popup motion error: ${stage}: ${message}`);
        printerr(error?.stack ?? '');
        if (!failure) {
            failure = error;
            Object.assign(reference, {stage, error: message});
        }
        return message;
    };
    try {
        await Scripting.disableHelperAutoExit();
        // GNOME opens the overview at startup, perhaps only after this began.
        await Scripting.sleep(1000);
        await waitFor('the overview to close', () => {
            Main.overview.hide();
            return !Main.overview.visible && !Main.overview.animationInProgress;
        });
        await Scripting.sleep(2000);
        for (const [name, capture] of Object.entries(FAMILIES)) {
            progress(`GREF popup motion stage ${name}`);
            const family = reference.families[name] = {};
            try {
                await capture(name, family);
            } catch (error) {
                family.error = fail(name, error);
            }
            // Written after every family, so a killed run keeps what it measured.
            save();
        }
    } catch (error) {
        fail('fixture', error);
        save();
    } finally {
        if (altHeld)
            releaseAlt();
    }
    if (failure)
        throw failure;
    print('GREF popup motion done');
}
