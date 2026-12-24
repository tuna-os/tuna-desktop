// GNOME 51 desktop-transition reference for Tuna Desktop's P-AN-10 gates.
// Run as: gnome-shell --headless --virtual-monitor 1280x800 --automation-script desktop-motion.js
// (scripts/tuna-gnome-reference --desktop-motion). Writes
// OUT/desktop-motion.json and OUT/desktop-<family>-<ms>.png.
//
// Families: the screenshot flash over the whole screen and over one area, the
// wallpaper crossfade and the hot-corner ripples. GNOME's own code starts each
// one with its own timing; this script only pauses and reads it.
//
// The frozen-transition sampler of motion.js and overview-motion.js: every
// ease() GNOME issues while a family is armed is paused at once, then seeked to
// the same exact time (Clutter.Timeline.advance plus the transition's own
// new-frame handler) before each frame. Here a transition can have a delay:
// until it is over GNOME has not touched the property, so neither does the
// sampler, and from then on the transition sits at (time - delay).
//
// A family that fails is recorded with its error and the next one still runs;
// the first failure also becomes the capture's `stage` and `error`.
//
// Sources relied on, gnome-shell tag 51.0 (js/ui/), unchanged in 51.2:
//   screenshot.js: ScreenshotService.ScreenshotAsync and ScreenshotAreaAsync
//     flash through _flashAsync once the picture is taken; Flashspot.fire.
//   misc/util.js: DBusSenderChecker serves the owner of an allowed bus name.
//   background.js: BackgroundManager._swapBackgroundActor fades the old actor
//     out over the new one, which is placed below it.
//   layout.js: PressureBarrier._trigger, HotCorner._toggleOverview.
//   ripples.js: Ripples.playAnimation and its three rings.
import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Shell from 'gi://Shell';
import St from 'gi://St';
import * as Config from 'resource:///org/gnome/shell/misc/config.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as Scripting from 'resource:///org/gnome/shell/ui/scripting.js';
import {Flashspot} from 'resource:///org/gnome/shell/ui/screenshot.js';

Gio._promisify(Shell.Screenshot.prototype, 'screenshot');

const OUT = GLib.getenv('GREF_OUT') ?? '/out';
// scripts/tuna-desktop-motion-reference expects these families and times.
const FLASH_DELAYS = [0, 125, 250, 375, 500];
const WALLPAPER_DELAYS = [0, 250, 500, 750, 1000];
// Both sides of each ring's delay (0, 50, 350) and end (830, 1050, 1350).
const RIPPLE_DELAYS = [0, 50, 100, 200, 350, 500, 700, 830, 1050, 1200, 1350];
// A caller GNOME's screenshot service serves (screenshot.js, ScreenshotService).
const PORTAL_NAME = 'org.freedesktop.impl.portal.desktop.gnome';
const FLASH_AREA = [320, 200, 400, 300];
const WALLPAPERS = ['l', 'd'].map(v => `file:///usr/share/backgrounds/gnome/adwaita-${v}.jxl`);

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
        if (!transition || armed.some(h => h.transition === transition))
            continue;
        // Also cancels a delay that is still running.
        transition.pause();
        armed.push({
            target, name, transition,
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
// The hot corner also opens the overview, which this adjustment drives.
const adjustmentEase = St.Adjustment.prototype.ease;
St.Adjustment.prototype.ease = function (value, params) {
    const result = adjustmentEase.call(this, value, params);
    if (armed)
        hold(this, ['value']);
    return result;
};

const isHeld = actor => armed.some(h => h.target === actor);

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
        if (ms < h.delay)
            continue;
        const at = Math.min(ms - h.delay, h.duration);
        h.transition.advance(at);
        h.transition.emit('new-frame', at);
    }
    await paintTwice();
}

async function release() {
    const transitions = armed.map(h => h.transition);
    armed = null;
    // A delayed transition waits for its delay again.
    transitions.forEach(t => t.start());
    await Scripting.sleep(2000);
}

// ---- Records ---------------------------------------------------------------
const reference = {
    gnome_shell: Config.PACKAGE_VERSION,
    monitor: GLib.getenv('GREF_SIZE') ?? '1280x800',
    families: {},
};
const save = () => GLib.file_set_contents(`${OUT}/desktop-motion.json`, JSON.stringify(reference, null, 1));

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
// translation, and its scale applies around `pivot` (a fraction of its size).
function record(actor) {
    const entry = {
        opacity: actor.opacity,
        scale: [actor.scale_x, actor.scale_y],
        pivot: [actor.pivot_point.x, actor.pivot_point.y],
        position: [actor.x + actor.translation_x, actor.y + actor.translation_y],
        size: [actor.width, actor.height],
    };
    if (actor instanceof Flashspot) {
        const {red, green, blue, alpha} = actor.get_theme_node().get_background_color();
        entry.color = [red, green, blue, alpha];
    }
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
// role once GNOME has started all of their transitions. Fills `family` as it
// goes, so a failure leaves what was measured.
async function sample(name, family, {delays, trigger, find}) {
    armed = [];
    try {
        await trigger();
        let actors;
        try {
            actors = await waitFor('GNOME to start the transition', find);
        } catch (error) {
            throw new Error(`${error.message}; it started ${armed.map(h => h.name).join() || 'none'}`);
        }
        await Scripting.sleep(150); // companions GNOME issues a moment later
        const roles = Object.entries(actors);
        family.transitions = roles.flatMap(([role, actor]) => armed.filter(h => h.target === actor).map(h => ({
            actor: role, property: h.name, duration_ms: h.duration, delay_ms: h.delay, mode: h.mode,
        })));
        family.samples = [];
        for (const ms of delays) {
            await seek(ms);
            const png = await screenshot(`desktop-${name}-${String(ms).padStart(4, '0')}`);
            family.samples.push({
                t_ms: ms, png,
                actors: Object.fromEntries(roles.map(([role, actor]) => [role, record(actor)])),
            });
        }
    } finally {
        await release();
    }
    family.settled_png = await screenshot(`desktop-${name}-settled`);
}

// ---- Families --------------------------------------------------------------
// Who has PORTAL_NAME, as far as the bus and /proc tell; never throws.
async function portalOwner() {
    const ask = async (method, name) => {
        const reply = await Gio.DBus.session.call('org.freedesktop.DBus', '/org/freedesktop/DBus',
            'org.freedesktop.DBus', method, new GLib.Variant('(s)', [name]),
            null, Gio.DBusCallFlags.NONE, 5000, null);
        return reply.deepUnpack()[0];
    };
    const found = [];
    try {
        const owner = await ask('GetNameOwner', PORTAL_NAME);
        found.push(`owned by ${owner}`);
        const pid = await ask('GetConnectionUnixProcessID', owner);
        found.push(`pid ${pid}`);
        const [, cmdline] = GLib.file_get_contents(`/proc/${pid}/cmdline`);
        found.push(new TextDecoder().decode(cmdline).replaceAll('\0', ' ').trim());
    } catch (error) {
        printerr(`GREF desktop motion: looking up the owner of ${PORTAL_NAME}: ${error.message}`);
    }
    return found.join(', ');
}

// Owns PORTAL_NAME; returns its release. The image has GNOME's real portal
// backend, which xdg-desktop-portal activates as the session starts: run.sh
// removes its service file, and an owner that allows replacement gives way.
async function ownPortalName() {
    let state = null;
    const id = Gio.DBus.session.own_name(PORTAL_NAME,
        Gio.BusNameOwnerFlags.DO_NOT_QUEUE | Gio.BusNameOwnerFlags.REPLACE,
        () => (state = 'acquired'), () => (state = 'lost'));
    const release = () => Gio.DBus.session.unown_name(id);
    try {
        await waitFor(`the bus name ${PORTAL_NAME}`, () => state);
        if (state === 'lost') {
            const owner = await portalOwner();
            throw new Error(`could not own ${PORTAL_NAME}${owner && `: ${owner}`}`);
        }
        await Scripting.sleep(500); // the service's own watch sees the new owner
    } catch (error) {
        release();
        throw error;
    }
    return release;
}

// A real call of GNOME's screenshot service with flash on. The service only
// serves gnome-settings-daemon and the portal, so this calls it as the portal.
// GNOME's unsafe mode would open it too, but puts an icon in the top bar
// (panel.js) and a notification banner (main.js) in the frames.
async function flash(name, family, method, signature, args, area) {
    family.trigger = `org.gnome.Shell.Screenshot.${method} with flash`;
    family.area = area;
    let reply;
    const releaseName = await ownPortalName();
    try {
        await sample(name, family, {
            delays: FLASH_DELAYS,
            trigger: () => {
                // Answered only once the flash is over, so not awaited here.
                reply = Gio.DBus.session.call('org.gnome.Shell.Screenshot', '/org/gnome/Shell/Screenshot',
                    'org.gnome.Shell.Screenshot', method,
                    new GLib.Variant(signature, [...args, true, `${GLib.get_tmp_dir()}/gref-${name}.png`]),
                    null, Gio.DBusCallFlags.NONE, 120000, null)
                    .then(result => ({result: result.deepUnpack()}), error => ({error}));
            },
            find: () => {
                const target = armed.find(h => h.target instanceof Flashspot)?.target;
                return target && {flash: target};
            },
        });
    } catch (error) {
        // A refused call is the cause of a flash that never came.
        const answer = await Promise.race([reply, Scripting.sleep(1000)]);
        throw answer?.error ? new Error(`${error.message}; ${method} failed: ${answer.error.message}`) : error;
    } finally {
        releaseName();
    }
    const {result, error} = await reply;
    if (!result?.[0])
        throw new Error(`${method} failed: ${error?.message ?? 'it returned false'}`);
}

async function wallpaper(name, family) {
    const [from, to] = WALLPAPERS;
    Object.assign(family, {trigger: 'org.gnome.desktop.background picture-uri', from, to});
    const settings = new Gio.Settings({schema_id: 'org.gnome.desktop.background'});
    const manager = Main.layoutManager._bgManagers[Main.layoutManager.primaryIndex];
    settings.set_string('picture-uri', from);
    await waitFor(`the wallpaper ${from}`, () => {
        const {background} = manager.backgroundActor.content;
        return background.isLoaded && background._file?.get_uri() === from;
    });
    await Scripting.sleep(2000); // its own crossfade
    const outgoing = manager.backgroundActor;
    await sample(name, family, {
        delays: WALLPAPER_DELAYS,
        trigger: () => settings.set_string('picture-uri', to),
        find: () => manager.backgroundActor !== outgoing && isHeld(outgoing) &&
            {outgoing, incoming: manager.backgroundActor},
    });
}

// What the pointer's pressure on the corner's barriers ends in; no pointer
// moves here. The overview opens under the rings, held at the same times.
async function ripples(name, family) {
    family.trigger = 'PressureBarrier._trigger of the primary monitor\'s hot corner';
    const corner = Main.layoutManager.hotCorners[Main.layoutManager.primaryIndex];
    if (!corner)
        throw new Error('GNOME made no hot corner');
    const {_ripple1: ring1, _ripple2: ring2, _ripple3: ring3} = corner._ripples;
    const rings = {ring1, ring2, ring3};
    await sample(name, family, {
        delays: RIPPLE_DELAYS,
        trigger: () => corner._pressureBarrier._trigger(),
        find: () => Object.values(rings).every(isHeld) && rings,
    });
}

const FAMILIES = {
    'flash-screen': (name, family) =>
        flash(name, family, 'Screenshot', '(bbs)', [false], [0, 0, global.screen_width, global.screen_height]),
    'flash-area': (name, family) =>
        flash(name, family, 'ScreenshotArea', '(iiiibs)', FLASH_AREA, FLASH_AREA),
    wallpaper,
    ripples,
};

export async function run() {
    let failure = null;
    const fail = (stage, error) => {
        const message = String(error?.message ?? error);
        printerr(`GREF desktop motion error: ${stage}: ${message}`);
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
            progress(`GREF desktop motion stage ${name}`);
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
    }
    if (failure)
        throw failure;
    print('GREF desktop motion done');
}
