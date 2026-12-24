// GNOME 51 transient-surface reference for Tuna Desktop's P-AN-09 gates.
// Run as: gnome-shell --headless --virtual-monitor 1280x800 --automation-script transient-motion.js
// (scripts/tuna-gnome-reference --transient-motion). Writes
// OUT/transient-motion.json and OUT/transient-<family>-<ms>.png.
//
// Families, all with full motion: the date menu opening and closing, the OSD
// showing, changing its level and hiding, a notification banner coming in and
// going out, and a modal dialog with its lightbox opening and closing. GNOME's
// own code starts each one with its own timing; this script only pauses and
// reads it, and never sets an animated value.
//
// The frozen-transition sampler of desktop-motion.js: every ease() GNOME issues
// while a family is armed is paused at once, then seeked to the same exact time
// (Clutter.Timeline.advance plus the transition's own new-frame handler) before
// each frame.
//
// A family that fails is recorded with its error and the next one still runs;
// the first failure also becomes the capture's `stage` and `error`. A family
// that needs its surface up first raises it itself when it is not.
//
// Sources relied on, gnome-shell tag 51.0 (js/ui/); 51.2 changes nothing used
// here:
//   popupMenu.js: PopupMenu.open and close, by default with
//     PopupAnimation.FULL; boxpointer.js: BoxPointer.open and close.
//   osdWindow.js: OsdWindowManager.showAll and hideAll. OsdWindow.show fades in
//     and arms HIDE_TIMEOUT, setLevel eases the bar of a visible OSD, and
//     cancel removes the timeout and calls _hide, which fades out.
//   messageTray.js: MessageTray._updateShowingNotification eases _bannerBin in
//     and _hideNotification out; _expireNotification is what Escape on the
//     banner calls.
//   endSessionDialog.js: the D-Bus Open and Close of a ModalDialog.
//   modalDialog.js: _fadeOpen and close fade the dialog; lightbox.js: lightOn
//     without a time lights the shade at once, so it fades with its dialog.
import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Shell from 'gi://Shell';
import St from 'gi://St';
import * as Config from 'resource:///org/gnome/shell/misc/config.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as Scripting from 'resource:///org/gnome/shell/ui/scripting.js';
import {State as BannerState} from 'resource:///org/gnome/shell/ui/messageTray.js';
import {ModalDialog, State as DialogState} from 'resource:///org/gnome/shell/ui/modalDialog.js';

Gio._promisify(Shell.Screenshot.prototype, 'screenshot');

const OUT = GLib.getenv('GREF_OUT') ?? '/out';
// scripts/tuna-transient-motion-reference expects these families and times.
const MENU_DELAYS = [0, 38, 75, 113, 150];
const FADE_DELAYS = [0, 25, 50, 75, 100]; // the OSD, its level and the dialog
const BANNER_DELAYS = [0, 50, 100, 150, 200];
const OSD_LEVELS = [0.25, 0.75];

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
            continue; // GNOME has not touched the property yet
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
const save = () => GLib.file_set_contents(`${OUT}/transient-motion.json`, JSON.stringify(reference, null, 1));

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
function record(role, actor) {
    const entry = {
        opacity: actor.opacity,
        scale: [actor.scale_x, actor.scale_y],
        pivot: [actor.pivot_point.x, actor.pivot_point.y],
        position: [actor.x + actor.translation_x, actor.y + actor.translation_y],
        size: [actor.width, actor.height],
    };
    if (role === 'level')
        entry.value = actor.value;
    if (role === 'lightbox') {
        // How dark the shade is: its radial effect's brightness and sharpness.
        const {brightness, sharpness} = actor.get_effect('radial');
        entry.vignette = [brightness, sharpness];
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
// role once GNOME has started its transitions. Fills `family` as it goes, so a
// failure leaves what was measured.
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
            const png = await screenshot(`transient-${name}-${String(ms).padStart(4, '0')}`);
            family.samples.push({
                t_ms: ms, png,
                actors: Object.fromEntries(roles.map(([role, actor]) => [role, record(role, actor)])),
            });
        }
    } finally {
        await release();
    }
    family.settled_png = await screenshot(`transient-${name}-settled`);
}

// A call of one of GNOME's own D-Bus services; an error names the method.
async function call(busName, path, iface, method, parameters) {
    try {
        await Gio.DBus.session.call(busName, path, iface, method, parameters,
            null, Gio.DBusCallFlags.NONE, 10000, null);
    } catch (error) {
        throw new Error(`${method} failed: ${error.message}`);
    }
}

// ---- Panel menu ------------------------------------------------------------
const dateMenu = () => Main.panel.statusArea.dateMenu.menu;
const heldMenu = () => isHeld(dateMenu().actor) && {menu: dateMenu().actor};

async function menuOpen(name, family) {
    family.trigger = 'PopupMenu.open of the date menu';
    await sample(name, family, {delays: MENU_DELAYS, trigger: () => dateMenu().open(), find: heldMenu});
}

async function menuClose(name, family) {
    family.trigger = 'PopupMenu.close of the date menu';
    if (!dateMenu().isOpen) {
        dateMenu().open();
        await waitFor('the date menu to open', () => dateMenu().isOpen);
        await Scripting.sleep(1000);
    }
    await sample(name, family, {delays: MENU_DELAYS, trigger: () => dateMenu().close(), find: heldMenu});
}

// ---- OSD -------------------------------------------------------------------
const osdWindow = () => Main.osdWindowManager._osdWindows[Main.layoutManager.primaryIndex];
const osdActors = () => ({osd: osdWindow(), level: osdWindow()._level});

// GNOME hides the OSD 1.5 s after it was last shown, sooner than its frames are
// taken. Only that wait is made longer; hideAll still ends it.
function showOsd(level) {
    Main.osdWindowManager.showAll(Gio.Icon.new_for_string('audio-volume-medium-symbolic'), null, level, 1);
    const osd = osdWindow();
    GLib.source_remove(osd._hideTimeoutId);
    osd._hideTimeoutId = GLib.timeout_add_seconds(GLib.PRIORITY_DEFAULT, 600, () => {
        osd._hide();
        return GLib.SOURCE_REMOVE;
    });
}

async function ensureOsd() {
    if (osdWindow().visible)
        return;
    showOsd(OSD_LEVELS[0]);
    await Scripting.sleep(1000);
}

async function osdShow(name, family) {
    family.trigger = 'OsdWindowManager.showAll';
    await sample(name, family, {
        delays: FADE_DELAYS,
        trigger: () => showOsd(OSD_LEVELS[0]),
        find: () => isHeld(osdWindow()) && osdActors(),
    });
}

async function osdLevel(name, family) {
    family.trigger = 'OsdWindowManager.showAll with another level while shown';
    await ensureOsd();
    await sample(name, family, {
        delays: FADE_DELAYS,
        trigger: () => showOsd(OSD_LEVELS[1]),
        find: () => isHeld(osdWindow()._level) && osdActors(),
    });
}

async function osdHide(name, family) {
    family.trigger = 'OsdWindowManager.hideAll';
    await ensureOsd();
    await sample(name, family, {
        delays: FADE_DELAYS,
        trigger: () => Main.osdWindowManager.hideAll(),
        find: () => isHeld(osdWindow()) && osdActors(),
    });
}

// ---- Notification banner ---------------------------------------------------
const notify = () => call('org.freedesktop.Notifications', '/org/freedesktop/Notifications',
    'org.freedesktop.Notifications', 'Notify',
    new GLib.Variant('(susssasa{sv}i)', ['System', 0, 'cog-wheel-symbolic',
        'Tuna Desktop reference', 'A notification banner, as GNOME 51 draws it', [], {}, 5000]));
const heldBanner = () => isHeld(Main.messageTray._bannerBin) && {banner: Main.messageTray._bannerBin};
const bannerShown = () => Main.messageTray._notificationState === BannerState.SHOWN;

async function bannerIn(name, family) {
    family.trigger = 'org.freedesktop.Notifications.Notify';
    await sample(name, family, {delays: BANNER_DELAYS, trigger: notify, find: heldBanner});
}

async function bannerOut(name, family) {
    family.trigger = 'MessageTray._expireNotification';
    if (!bannerShown()) {
        await notify();
        await waitFor('the banner to be shown', bannerShown);
    }
    await sample(name, family, {
        delays: BANNER_DELAYS,
        trigger: () => Main.messageTray._expireNotification(),
        find: heldBanner,
    });
}

// ---- Modal dialog ----------------------------------------------------------
// GNOME's end-session dialog (Log Out, no inhibitors), as gnome-session opens
// it; its countdown is far longer than the capture.
const endSession = (method, parameters) => call(Gio.DBus.session.unique_name,
    '/org/gnome/SessionManager/EndSessionDialog', 'org.gnome.SessionManager.EndSessionDialog', method, parameters);
const openDialog = () => endSession('Open', new GLib.Variant('(uuuao)', [0, 0, 600, []]));
let dialog = null;

function heldDialog() {
    dialog = armed.find(h => h.target instanceof ModalDialog)?.target ?? dialog;
    return dialog && isHeld(dialog) && {dialog, lightbox: dialog._lightbox};
}

async function modalOpen(name, family) {
    family.trigger = 'org.gnome.SessionManager.EndSessionDialog.Open';
    await sample(name, family, {delays: FADE_DELAYS, trigger: openDialog, find: heldDialog});
}

async function modalClose(name, family) {
    family.trigger = 'org.gnome.SessionManager.EndSessionDialog.Close';
    if (dialog?.state !== DialogState.OPENED) {
        await openDialog();
        await Scripting.sleep(1000);
    }
    await sample(name, family, {delays: FADE_DELAYS, trigger: () => endSession('Close', null), find: heldDialog});
}

const FAMILIES = {
    'panel-menu-open': menuOpen,
    'panel-menu-close': menuClose,
    'osd-show': osdShow,
    'osd-level': osdLevel,
    'osd-hide': osdHide,
    'banner-in': bannerIn,
    'banner-out': bannerOut,
    'modal-open': modalOpen,
    'modal-close': modalClose,
};

export async function run() {
    let failure = null;
    const fail = (stage, error) => {
        const message = String(error?.message ?? error);
        printerr(`GREF transient motion error: ${stage}: ${message}`);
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
            progress(`GREF transient motion stage ${name}`);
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
    print('GREF transient motion done');
}
