// GNOME 51 banner and lock-screen notification reference for Tuna Desktop's
// P-NT-03 pair (#3278).
// Run as: gnome-shell --headless --virtual-monitor 1280x800 --automation-script notifications.js
// (scripts/tuna-gnome-reference --notifications). For each state writes
// <state>.png and .json (visible styled actors, as capture.js):
//   26-notify-collapsed       a normal banner, collapsed
//   26b-notify-force-expanded a normal banner of an app with force-expanded
//   26c-notify-critical       a critical banner
//   27-notify-lock            the lock screen, details off
//   27b-notify-lock-details   the same with details on for both apps
//   27c-notify-lock-excluded  the same with one app kept off the lock screen
//
// The notifications come through org.freedesktop.Notifications from the two
// apps of scripts/lib/tuna-notify-capture-client.py; the policy is set through
// GNOME's own settings keys.
//
// Sources relied on, tag 51.0: gnome-shell js/ui/messageTray.js
// (_updateShowingNotification expands critical and force-expanded banners),
// js/ui/notificationDaemon.js (FdoNotificationDaemonSource goes with its
// sender) and js/ui/unlockDialog.js (NotificationsBox).
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Shell from 'gi://Shell';
import St from 'gi://St';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as Scripting from 'resource:///org/gnome/shell/ui/scripting.js';

Gio._promisify(Shell.Screenshot.prototype, 'screenshot');

const OUT = GLib.getenv('GREF_OUT') ?? '/out';
const CLIENT = '/proof-lib/tuna-notify-capture-client.py';
const SCHEMA = 'org.gnome.desktop.notifications';
const MAIL = 'Tuna Capture Mail';
const CHAT = 'Tuna Capture Chat';

function walk(actor, visit) {
    if (!actor.visible)
        return;
    visit(actor);
    for (const child of actor.get_children())
        walk(child, visit);
}

// The same records as capture.js's dump().
function styledActors() {
    const out = [];
    walk(global.stage, actor => {
        const style = actor instanceof St.Widget ? actor.get_style_class_name() : null;
        const name = actor.get_name?.() ?? null;
        if (!style && !name)
            return;
        const [x, y] = actor.get_transformed_position();
        const [w, h] = actor.get_transformed_size();
        if (w <= 0 || h <= 0)
            return;
        const entry = {
            class: style, name, type: actor.constructor.$gtype.name,
            rect: [Math.round(x), Math.round(y), Math.round(w), Math.round(h)],
        };
        if (actor instanceof St.Label || actor instanceof St.Button)
            entry.text = actor.text ?? actor.label ?? null;
        if (actor instanceof St.Widget) {
            const node = actor.get_theme_node();
            try {
                entry.font = node.get_font().to_string();
                entry.fg = node.get_foreground_color().to_string();
                entry.bg = node.get_background_color().to_string();
            } catch {}
        }
        out.push(entry);
    });
    return out;
}

function save(state) {
    // An image encoder that cannot start leaves an empty file and no error.
    const file = Gio.File.new_for_path(`${OUT}/${state}.png`);
    if (file.query_info('standard::size', Gio.FileQueryInfoFlags.NONE, null).get_size() === 0)
        throw new Error(`${state}.png is empty: GNOME could not encode the frame`);
    GLib.file_set_contents(`${OUT}/${state}.json`, JSON.stringify(styledActors(), null, 1));
    print(`GREF captured ${state}`);
}

async function shot(state) {
    await Scripting.sleep(700);
    await Scripting.waitLeisure();
    const file = Gio.File.new_for_path(`${OUT}/${state}.png`);
    const stream = file.replace(null, false, Gio.FileCreateFlags.NONE, null);
    await new Shell.Screenshot().screenshot(false, stream);
    stream.close(null);
    save(state);
}

// The lock screen blanks ordinary screenshots: compose the stage, as
// capture.js's shotStage() does.
async function lockShot(state) {
    await Scripting.sleep(700);
    const [content] = await new Shell.Screenshot().screenshot_stage_to_content();
    const texture = content.get_texture();
    const file = Gio.File.new_for_path(`${OUT}/${state}.png`);
    const stream = file.replace(null, false, Gio.FileCreateFlags.NONE, null);
    await Shell.Screenshot.composite_to_stream(texture, 0, 0,
        texture.get_width(), texture.get_height(), 1, null, 0, 0, 1, stream);
    stream.close(null);
    save(state);
}

async function waitFor(what, ready) {
    for (let i = 0; i < 300; i++) {
        if (ready())
            return;
        await Scripting.sleep(100);
    }
    throw new Error(`${what} in 30 s; the labels shown: ${JSON.stringify(labels())}`);
}

function labels() {
    const texts = [];
    walk(global.stage, actor => {
        if (actor instanceof St.Label && actor.mapped && actor.text)
            texts.push(actor.text);
    });
    return texts;
}

const shows = text => labels().some(label => label.includes(text));

const clients = [];
function send(app, urgency) {
    clients.push(Gio.Subprocess.new(['/usr/bin/python3', CLIENT, 'send', app, urgency],
        Gio.SubprocessFlags.NONE));
}

// What the shell holds when a lock-screen wait fails, and that state's frame.
// Nothing here may take the place of the wait's own error.
async function diagnoseLock() {
    const tell = (what, read) => {
        try {
            printerr(`GREF lock ${what}: ${JSON.stringify(read())}`);
        } catch (error) {
            printerr(`GREF lock ${what}: unreadable: ${error?.message ?? error}`);
        }
    };
    tell('sources', () => Main.messageTray.getSources().map(source => ({
        title: source.title,
        notifications: source.notifications.length,
        unseen: source.unseenCount,
        showInLockScreen: source.policy.showInLockScreen,
    })));
    // In the order sent; an exited process has no identifier.
    tell('clients alive', () => clients.map(client => client.get_identifier() !== null));
    tell('shield locked', () => Main.screenShield.locked);
    tell('notification box visible',
        () => Main.screenShield._dialog?._notificationsBox?.visible ?? null);
    try {
        await lockShot('27x-notify-lock-failure');
    } catch (error) {
        printerr(`GREF lock failure frame: ${error?.message ?? error}`);
    }
}

async function lockWait(what, ready) {
    try {
        await waitFor(what, ready);
    } catch (error) {
        await diagnoseLock();
        throw error;
    }
}

// The lock screen lists sources and their notifications in the order they
// arrive, and the senders race: wait for each before sending the next, so every
// run draws the same list.
async function deliver(app, urgency, title, count) {
    send(app, urgency);
    await lockWait(`the ${app} ${urgency} notification was not listed`, () =>
        Main.messageTray.getSources().find(s => s.title === title)?.notifications.length === count);
}

// Their notifications go with them.
async function quitClients() {
    for (const client of clients.splice(0))
        client.force_exit();
    await waitFor('the notifications did not leave with their senders', () =>
        !Main.messageTray._banner &&
        !Main.messageTray.getSources().some(s => [MAIL, CHAT].includes(s.title)));
}

async function banner(state, app, urgency, expanded) {
    send(app, urgency);
    // The tray slides the banner down to y 0.
    await waitFor(`no ${app} ${urgency} banner`, () =>
        shows(`${app} ${urgency} summary`) && Main.messageTray._bannerBin.y === 0);
    if (Main.messageTray._banner.expanded !== expanded)
        throw new Error(`the ${app} ${urgency} banner is ${expanded ? 'not ' : ''}expanded`);
    await shot(state);
    if (!shows(`${app} ${urgency} summary`))
        throw new Error(`the ${app} ${urgency} banner left while ${state} was taken`);
    await quitClients();
}

function appSettings(app) {
    return new Gio.Settings({
        schema_id: `${SCHEMA}.application`,
        path: `/org/gnome/desktop/notifications/application/tuna-capture-${app}/`,
    });
}

export async function run() {
    try {
        await Scripting.disableHelperAutoExit();
        Main.overview.hide();
        await Scripting.sleep(1500);
        if (Main.overview.visible)
            throw new Error('the startup overview is still open');
        const global_ = new Gio.Settings({schema_id: SCHEMA});
        global_.set_boolean('show-banners', true);
        global_.set_boolean('show-in-lock-screen', true);
        const mail = appSettings('mail');
        const chat = appSettings('chat');
        chat.set_boolean('force-expanded', true);

        await banner('26-notify-collapsed', 'mail', 'normal', false);
        await banner('26b-notify-force-expanded', 'chat', 'normal', true);
        await banner('26c-notify-critical', 'mail', 'critical', true);

        const shield = Main.screenShield;
        if (!shield)
            throw new Error('no screen shield to lock');
        shield.lock(false);
        await Scripting.sleep(3000);
        // Without gnome-settings-daemon the shield stays faded to black.
        shield._shortLightbox?.lightOff(0);
        shield._longLightbox?.lightOff(0);
        // Sent while locked, so nothing has seen them.
        await deliver('mail', 'normal', MAIL, 1);
        await deliver('mail', 'critical', MAIL, 2);
        await deliver('chat', 'normal', CHAT, 1);
        await lockWait('the lock screen does not name both apps',
            () => shows(MAIL) && shows(CHAT) && labels().includes('2'));
        if (shows('summary') || shows('body:'))
            throw new Error('the lock screen shows details that are off');
        await lockShot('27-notify-lock');

        mail.set_boolean('details-in-lock-screen', true);
        chat.set_boolean('details-in-lock-screen', true);
        await lockWait('details on did not show both apps\' notifications',
            () => shows('mail normal summary') && shows('mail critical summary') &&
                shows('chat normal summary'));
        await lockShot('27b-notify-lock-details');

        chat.set_boolean('show-in-lock-screen', false);
        await lockWait('the excluded app stayed on the lock screen',
            () => shows('mail normal summary') && shows('mail critical summary') &&
                !shows(CHAT) && !shows('chat normal'));
        await lockShot('27c-notify-lock-excluded');
        print('GREF notifications done');
    } catch (error) {
        printerr(`GREF notifications error: ${error?.message ?? error}`);
        throw error;
    } finally {
        for (const client of clients)
            client.force_exit();
    }
}
