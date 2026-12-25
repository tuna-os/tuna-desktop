// GNOME 51 message-list and keyboard popup reference for Tuna Desktop's P-AN-09
// gates. It is beside popup-motion.js, not in it: the committed references pin
// their scripts' sha256.
// Run as: gnome-shell --headless --virtual-monitor 1280x800 --automation-script message-motion.js
// (scripts/tuna-gnome-reference --message-motion). Writes OUT/message-motion.json
// and OUT/message-<family>-<ms>.png.
//
// Families, all with full motion: a message added to the date menu's list and
// removed from it, a notification card expanding and collapsing, and the
// on-screen keyboard's extended-key popup opening and closing. GNOME's own code
// starts and times each one; this script only pauses, seeks and reads, and
// never sets an animated value.
//
// Messages are notifications of the script's own source, acknowledged so that
// no banner covers the list. A card is expanded and collapsed, and the popup
// shown and hidden, with the methods GNOME's expand button and long press call.
//
// The frozen-transition sampler of popup-motion.js, without its second step.
// A family that fails is recorded with its error and the next one still runs;
// the first failure also becomes the capture's `stage` and `error`.
//
// Sources relied on, gnome-shell tag 51.0 (js/ui/):
//   messageList.js: MessageView._addMessageAtIndex and _removeMessage ease the
//     scale of the item around a group over 100 ms, and
//     NotificationMessageGroup._removeNotification that of the item around its
//     card; Message.expand and unexpand ease the body's expansion, the action
//     area's scale and the expand button's angle over MessageTray.ANIMATION_TIME.
//   keyboard.js: Key._ensureExtendedKeysPopup, _showSubkeys and _hideSubkeys.
//   boxpointer.js: BoxPointer.open and close ease over 150 ms.
//   dateMenu.js, calendar.js: the date menu's _messageList._messageView.
import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Shell from 'gi://Shell';
import St from 'gi://St';
import * as Config from 'resource:///org/gnome/shell/misc/config.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as MessageTray from 'resource:///org/gnome/shell/ui/messageTray.js';
import * as Scripting from 'resource:///org/gnome/shell/ui/scripting.js';

Gio._promisify(Shell.Screenshot.prototype, 'screenshot');

const OUT = GLib.getenv('GREF_OUT') ?? '/out';
// scripts/tuna-message-motion-reference expects these families and times.
const ZOOM_DELAYS = [0, 25, 50, 75, 100];
const EXPAND_DELAYS = [0, 50, 100, 150, 200];
const POPUP_DELAYS = [0, 50, 75, 100, 150];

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

const heldOn = (actor, name) => armed.find(h => h.target === actor && h.name === name);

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
        const since = ms - h.delay;
        if (since < 0)
            continue; // GNOME has not touched the property yet
        const at = Math.min(since, h.duration);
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
const save = () => GLib.file_set_contents(`${OUT}/message-motion.json`, JSON.stringify(reference, null, 1));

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
function record(actor) {
    return {
        opacity: actor.opacity,
        position: [actor.x + actor.translation_x, actor.y + actor.translation_y],
        size: [actor.width, actor.height],
        scale: [actor.scale_x, actor.scale_y],
        translation: [actor.translation_x, actor.translation_y],
        rotation: actor.rotation_angle_z,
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
        family.transitions = roles.flatMap(([role, actor]) =>
            armed.filter(h => h.target === actor).map(h => ({
                actor: role, property: h.name, start_ms: 0,
                duration_ms: h.duration, delay_ms: h.delay, mode: h.mode,
            })));
        family.samples = [];
        for (const ms of delays) {
            await seek(ms);
            const png = await screenshot(`message-${name}-${String(ms).padStart(4, '0')}`);
            family.samples.push({
                t_ms: ms, png,
                actors: Object.fromEntries(roles.map(([role, actor]) => [role, record(actor)])),
            });
        }
    } finally {
        await release();
    }
    family.settled_png = await screenshot(`message-${name}-settled`);
}

// ---- Message list ----------------------------------------------------------
const dateMenu = () => Main.panel.statusArea.dateMenu;
const messageView = () => dateMenu()._messageList._messageView;
let current = null; // the {source, notification} in the list

async function ensureDateMenu() {
    if (!dateMenu().menu.isOpen) {
        dateMenu().menu.open();
        await Scripting.sleep(1000);
    }
}

// A card with more body than one line and an action, so that it can expand.
function addMessage() {
    const source = new MessageTray.Source({title: 'Tuna reference', iconName: 'dialog-information-symbolic'});
    Main.messageTray.add(source);
    const notification = new MessageTray.Notification({
        source,
        title: 'Tuna reference',
        body: 'A notification body long enough to wrap onto several lines of the card. '.repeat(3),
        acknowledged: true,
    });
    notification.addAction('Reply', () => {});
    source.addNotification(notification);
    current = {source, notification};
}

// The list's item around the group, and the group's card and the item around it.
const groupOf = ({source}) => messageView()._notificationSourceToGroup.get(source);
const cardOf = entry => groupOf(entry)?._notificationToMessage.get(entry.notification);

async function ensureMessage() {
    await ensureDateMenu();
    if (!current) {
        addMessage();
        await Scripting.sleep(1000);
    }
}

async function messageAdd(name, family) {
    family.trigger = 'MessageTray.Source.addNotification';
    await ensureDateMenu();
    await sample(name, family, {
        delays: ZOOM_DELAYS,
        trigger: addMessage,
        find: () => {
            const item = groupOf(current)?.get_parent();
            return item && heldOn(item, 'scale-x') && {item};
        },
    });
}

async function messageRemove(name, family) {
    family.trigger = 'Notification.destroy';
    await ensureMessage();
    const item = groupOf(current).get_parent();
    const message = cardOf(current).get_parent();
    const {notification} = current;
    current = null;
    await sample(name, family, {
        delays: ZOOM_DELAYS,
        trigger: () => notification.destroy(),
        find: () => heldOn(item, 'scale-x') && {item, message},
    });
}

// ---- Notification card -----------------------------------------------------
const cardActors = card => ({
    card, body: card._bodyBin, action: card._actionBin, button: card._header.expandButton,
});

async function cardMotion(name, family, method, expanded) {
    family.trigger = `Message.${method}`;
    await ensureMessage();
    const actors = cardActors(cardOf(current));
    if (expanded && !actors.card.expanded) {
        actors.card.expand(true);
        await Scripting.sleep(1000);
    }
    await sample(name, family, {
        delays: EXPAND_DELAYS,
        trigger: () => actors.card[method](true),
        find: () => heldOn(actors.body, '@layout.expansion') && actors,
    });
}

const cardExpand = (name, family) => cardMotion(name, family, 'expand', false);
const cardCollapse = (name, family) => cardMotion(name, family, 'unexpand', true);

// ---- Keyboard popup --------------------------------------------------------
let extendedKey = null;

// Of the keys on the shown layer with extended keys, e if it is one.
function findKey(actor) {
    const found = [];
    const walk = a => {
        if (a.keyButton && a._extendedKeys?.length && a.is_mapped())
            found.push(a);
        a.get_children().forEach(walk);
    };
    walk(actor);
    return found.find(k => k.keyButton.label === 'e') ?? found[0];
}

async function ensureKeyboard() {
    if (extendedKey)
        return;
    if (dateMenu().menu.isOpen) {
        dateMenu().menu.close();
        await Scripting.sleep(1000);
    }
    new Gio.Settings({schema_id: 'org.gnome.desktop.a11y.applications'})
        .set_boolean('screen-keyboard-enabled', true);
    await waitFor('GNOME to make the keyboard', () => Main.keyboard.keyboardActor);
    Main.keyboard.open(Main.layoutManager.primaryIndex);
    await waitFor('the keyboard to show', () => Main.keyboard.visible);
    await Scripting.sleep(1000);
    extendedKey = await waitFor('a key with extended keys', () => findKey(Main.keyboard.keyboardActor));
}

async function keyPopup(name, family, method) {
    family.trigger = `Key.${method}`;
    await ensureKeyboard();
    const popup = () => extendedKey._menu?.actor;
    if (method === '_hideSubkeys' && !popup()?.is_mapped()) {
        extendedKey._ensureExtendedKeysPopup();
        extendedKey._showSubkeys();
        await Scripting.sleep(1000);
    }
    await sample(name, family, {
        delays: POPUP_DELAYS,
        trigger: () => {
            extendedKey._ensureExtendedKeysPopup();
            extendedKey[method]();
        },
        find: () => heldOn(popup(), 'opacity') && {popup: popup()},
    });
}

const FAMILIES = {
    'message-add': messageAdd,
    'message-remove': messageRemove,
    'card-expand': cardExpand,
    'card-collapse': cardCollapse,
    'key-popup-open': (name, family) => keyPopup(name, family, '_showSubkeys'),
    'key-popup-close': (name, family) => keyPopup(name, family, '_hideSubkeys'),
};

export async function run() {
    let failure = null;
    const fail = (stage, error) => {
        const message = String(error?.message ?? error);
        printerr(`GREF message motion error: ${stage}: ${message}`);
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
            progress(`GREF message motion stage ${name}`);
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
    print('GREF message motion done');
}
