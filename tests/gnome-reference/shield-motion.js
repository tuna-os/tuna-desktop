// GNOME 51 lock-curtain and screen-transition reference for Tuna Desktop's P-AN-10 gates.
// Run as: gnome-shell --headless --virtual-monitor 1280x800 --automation-script shield-motion.js
// (scripts/tuna-gnome-reference --shield-motion). Writes
// OUT/shield-motion.json and OUT/shield-<family>-<ms>.png.
//
// Families, all with full motion: the screen transition GNOME covers a style
// change with, the lock curtain coming down, and the curtain lifting. GNOME's
// own code starts each one with its own timing; this script only pauses and
// reads it, and never sets an animated value. The screen transition runs
// first, before anything locks the session.
//
// The frozen-transition sampler of desktop-motion.js: every ease() GNOME issues
// while a family is armed is paused at once, then seeked to the same exact time
// (Clutter.Timeline.advance plus the transition's own new-frame handler) before
// each frame; one with a delay is left alone until that is over. Here GNOME can
// also ease a property again, or stop easing it, while its transition is held:
// only the transition still on the actor is seeked, recorded and let go.
//
// A family that fails is recorded with its error and the next one still runs;
// the first failure also becomes the capture's `stage` and `error`.
//
// Sources relied on, gnome-shell tag 51.0 (js/ui/); 51.2 changes nothing used
// here:
//   shellDBus.js: GnomeShell.ScreenTransitionAsync serves only allowed senders.
//   layout.js: ScreenTransition.run fades a picture of the screen out over it.
//   screenShield.js: lock, _resetLockScreen and _lockScreenShown lower the
//     curtain, then fade the short lightbox to black. deactivate and
//     _continueDeactivate lift it: _hideLockScreen eases the curtain, and
//     _continueDeactivate then eases the same property again with another
//     duration. environment.js: an ease removes the property's transition.
import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Shell from 'gi://Shell';
import St from 'gi://St';
import * as Config from 'resource:///org/gnome/shell/misc/config.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as Scripting from 'resource:///org/gnome/shell/ui/scripting.js';

Gio._promisify(Shell.Screenshot.prototype, 'screenshot_stage_to_content');
Gio._promisify(Shell.Screenshot, 'composite_to_stream');

const OUT = GLib.getenv('GREF_OUT') ?? '/out';
// scripts/tuna-shield-motion-reference expects these families and times.
const SCREEN_DELAYS = [0, 250, 375, 500, 625, 750];
const LOWER_DELAYS = [0, 62, 125, 187, 250];
const LIFT_DELAYS = [0, 62, 125, 187, 250, 300];
// A caller GNOME's shell service serves (shellDBus.js, GnomeShell).
const PORTAL_NAME = 'org.freedesktop.impl.portal.desktop.gnome';

const EASE_PARAMS = new Set(['duration', 'mode', 'delay', 'repeatCount',
    'autoReverse', 'animationRequired', 'onComplete', 'onStopped']);
const MODES = Object.fromEntries(Object.entries(Clutter.AnimationMode)
    .filter(([k, v]) => typeof v === 'number' && k === k.toUpperCase())
    .map(([k, v]) => [v, k]));

// ---- Frozen-transition sampler -------------------------------------------
let armed = null;

function hold(target, names) {
    for (const name of names) {
        // Whatever was held for this property has just been replaced.
        armed = armed.filter(h => h.target !== target || h.name !== name);
        const transition = target.get_transition(name);
        if (!transition)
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

// Forgets the transitions GNOME has since taken off their actors.
function dropRemoved() {
    armed = armed.filter(h => h.target.get_transition(h.name) === h.transition);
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

const isHeld = actor => {
    dropRemoved();
    return armed.some(h => h.target === actor);
};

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
    dropRemoved();
    for (const h of armed) {
        if (ms < h.delay)
            continue; // GNOME has not touched the property yet
        const at = Math.min(ms - h.delay, h.duration);
        h.transition.advance(at);
        h.transition.emit('new-frame', at);
    }
    await paintTwice();
}

async function release() {
    dropRemoved();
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
const save = () => GLib.file_set_contents(`${OUT}/shield-motion.json`, JSON.stringify(reference, null, 1));

// Progress goes to stderr too: stdout may still be buffered when the session
// is killed, and the failure summary reads these lines from the log.
function progress(line) {
    print(line);
    printerr(line);
}

// An ordinary screenshot is blank while the session is locked; this composes
// the stage as GNOME's screenshot UI does (capture.js, shotStage).
async function screenshot(name) {
    const [content] = await new Shell.Screenshot().screenshot_stage_to_content();
    const texture = content.get_texture();
    const file = Gio.File.new_for_path(`${OUT}/${name}.png`);
    const stream = file.replace(null, false, Gio.FileCreateFlags.NONE, null);
    await Shell.Screenshot.composite_to_stream(texture, 0, 0,
        texture.get_width(), texture.get_height(), 1, null, 0, 0, 1, stream);
    stream.close(null);
    return `${name}.png`;
}

// Where the actor is and how it is drawn; the position includes its
// translation.
function record(actor) {
    return {
        opacity: actor.opacity,
        translation: [actor.translation_x, actor.translation_y],
        position: [actor.x + actor.translation_x, actor.y + actor.translation_y],
        size: [actor.width, actor.height],
        scale: [actor.scale_x, actor.scale_y],
    };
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

// `trigger` makes GNOME start the family's transition of `actor`, recorded as
// `role`; `settle` waits for what GNOME does after it. Fills `family` as it
// goes, so a failure leaves what was measured.
async function sample(name, family, {delays, role, actor, trigger, settle}) {
    armed = [];
    try {
        await trigger();
        try {
            await waitFor('GNOME to start the transition', () => isHeld(actor));
        } catch (error) {
            throw new Error(`${error.message}; it left ${armed.map(h => h.name).join() || 'none'}`);
        }
        await Scripting.sleep(150); // companions GNOME issues a moment later
        dropRemoved();
        family.transitions = armed.filter(h => h.target === actor).map(h => ({
            actor: role, property: h.name, duration_ms: h.duration, delay_ms: h.delay, mode: h.mode,
        }));
        family.samples = [];
        for (const ms of delays) {
            await seek(ms);
            const png = await screenshot(`shield-${name}-${String(ms).padStart(4, '0')}`);
            family.samples.push({t_ms: ms, png, actors: {[role]: record(actor)}});
        }
    } finally {
        await release();
    }
    await settle?.();
    family.settled_png = await screenshot(`shield-${name}-settled`);
}

// ---- Screen transition -----------------------------------------------------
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
        printerr(`GREF shield motion: looking up the owner of ${PORTAL_NAME}: ${error.message}`);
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

// The method GNOME Settings calls before it changes the style, called as the
// portal. Nothing changes under the picture here, so the frames look alike: the
// measurement is the recorded opacity.
async function screenTransition(name, family) {
    family.trigger = 'org.gnome.Shell.ScreenTransition';
    const releaseName = await ownPortalName();
    try {
        await sample(name, family, {
            delays: SCREEN_DELAYS,
            role: 'screen',
            actor: Main.layoutManager.screenTransition,
            trigger: async () => {
                try {
                    await Gio.DBus.session.call('org.gnome.Shell', '/org/gnome/Shell', 'org.gnome.Shell',
                        'ScreenTransition', null, null, Gio.DBusCallFlags.NONE, 10000, null);
                } catch (error) {
                    throw new Error(`ScreenTransition failed: ${error.message}`);
                }
            },
        });
    } finally {
        releaseName();
    }
}

// ---- Lock curtain ----------------------------------------------------------
function screenShield() {
    if (!Main.screenShield)
        throw new Error('GNOME made no screen shield, so it cannot lock (are the gdm and logind stubs up?)');
    return Main.screenShield;
}

// GNOME fades the short lightbox to black once the curtain is down, and is
// active when that ends. Without gnome-settings-daemon nothing wakes the screen
// again, so every later frame would be black: lift both lightboxes, as
// capture.js does. Neither is part of the curtain's motion.
async function curtainSettled() {
    const shield = screenShield();
    await waitFor('the lock screen to be active', () => shield.active);
    shield._shortLightbox?.lightOff(0);
    shield._longLightbox?.lightOff(0);
    await Scripting.sleep(500);
}

async function curtainLower(name, family) {
    family.trigger = 'ScreenShield.lock(true)';
    const shield = screenShield();
    await sample(name, family, {
        delays: LOWER_DELAYS,
        role: 'curtain',
        actor: shield._lockDialogGroup,
        trigger: () => shield.lock(true),
        settle: curtainSettled,
    });
}

async function curtainLift(name, family) {
    family.trigger = 'ScreenShield.deactivate(true)';
    const shield = screenShield();
    if (!shield.locked)
        shield.lock(false);
    await curtainSettled();
    await sample(name, family, {
        delays: LIFT_DELAYS,
        role: 'curtain',
        actor: shield._lockDialogGroup,
        trigger: () => shield.deactivate(true),
    });
}

const FAMILIES = {
    'screen-transition': screenTransition,
    'curtain-lower': curtainLower,
    'curtain-lift': curtainLift,
};

export async function run() {
    let failure = null;
    const fail = (stage, error) => {
        const message = String(error?.message ?? error);
        printerr(`GREF shield motion error: ${stage}: ${message}`);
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
            progress(`GREF shield motion stage ${name}`);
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
    print('GREF shield motion done');
}
