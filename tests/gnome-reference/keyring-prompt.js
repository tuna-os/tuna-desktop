// GNOME 51 keyring dialog reference for Tuna Desktop's P-SY-19 pair (#2673).
// Run as: gnome-shell --headless --virtual-monitor 1280x800 --automation-script keyring-prompt.js
// (scripts/tuna-gnome-reference --keyring-prompt). For each state writes
// <state>.png and .json (visible styled actors, as capture.js):
//   25-keyring-unlock  a locked login keyring's password is asked for
//   25b-keyring-wrong  the same after a wrong password, with its warning
//   25c-keyring-new    a new keyring's password is chosen
//
// The dialog is GNOME's own, asked for by the real gnome-keyring-daemon
// (scripts/lib/tuna-keyring-prompt-client.sh); the passwords are typed on a
// virtual keyboard. Nothing here creates or shows the dialog.
//
// Sources relied on, tag 51.2: gnome-shell js/ui/components/keyring.js (a
// ModalDialog with style class prompt-dialog, two St.PasswordEntry, an
// St.Label with class prompt-dialog-error-label whose opacity is 0 without a
// warning) and js/ui/dialog.js (St.Label title and description, St.Button).
import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Shell from 'gi://Shell';
import St from 'gi://St';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as Scripting from 'resource:///org/gnome/shell/ui/scripting.js';

Gio._promisify(Shell.Screenshot.prototype, 'screenshot');

const OUT = GLib.getenv('GREF_OUT') ?? '/out';
const CLIENT = '/proof-lib/tuna-keyring-prompt-client.sh';
const WRONG_PASSWORD = 'wrong-pass';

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

async function shot(state) {
    await Scripting.sleep(700);
    await Scripting.waitLeisure();
    const file = Gio.File.new_for_path(`${OUT}/${state}.png`);
    const stream = file.replace(null, false, Gio.FileCreateFlags.NONE, null);
    await new Shell.Screenshot().screenshot(false, stream);
    stream.close(null);
    // An image encoder that cannot start leaves an empty file and no error.
    if (file.query_info('standard::size', Gio.FileQueryInfoFlags.NONE, null).get_size() === 0)
        throw new Error(`${state}.png is empty: GNOME could not encode the frame`);
    GLib.file_set_contents(`${OUT}/${state}.json`, JSON.stringify(styledActors(), null, 1));
}

// What the dialog shows: its texts, how many entries, and the warning.
function dialog() {
    let found = null;
    walk(global.stage, actor => {
        if (!(actor instanceof St.Widget) || !actor.has_style_class_name('prompt-dialog') || !actor.mapped)
            return;
        found = {texts: [], entries: [], warning: ''};
        walk(actor, child => {
            if (child instanceof St.Entry) {
                found.entries.push(child);
            } else if (child instanceof St.Label) {
                if (child.has_style_class_name('prompt-dialog-error-label'))
                    found.warning = child.opacity > 0 ? child.text : '';
                else
                    found.texts.push(child.text);
            }
        });
    });
    return found;
}

async function waitFor(what, ready) {
    for (let i = 0; i < 300; i++) {
        const shown = dialog();
        if (ready(shown))
            return shown;
        await Scripting.sleep(100);
    }
    const shown = dialog();
    throw new Error(`${what} in 30 s; the dialog: ${shown
        ? JSON.stringify({...shown, entries: shown.entries.length}) : 'none'}`);
}

let keyboard = null;
async function key(keyval) {
    keyboard ??= global.stage.context.get_backend().get_default_seat()
        .create_virtual_device(Clutter.InputDeviceType.KEYBOARD_DEVICE);
    for (const state of [Clutter.KeyState.PRESSED, Clutter.KeyState.RELEASED]) {
        keyboard.notify_keyval(GLib.get_monotonic_time(), keyval, state);
        await Scripting.sleep(40);
    }
}

function client(action) {
    return Gio.Subprocess.new(['/bin/sh', CLIENT, action, GLib.get_user_runtime_dir()],
        Gio.SubprocessFlags.NONE);
}

export async function run() {
    const clients = [];
    try {
        await Scripting.disableHelperAutoExit();
        Main.overview.hide();
        await Scripting.sleep(1500);
        if (Main.overview.visible)
            throw new Error('the startup overview is still open');
        if (dialog())
            throw new Error('a dialog shows before any client asked');

        clients.push(client('unlock'));
        const unlock = await waitFor('no dialog for the locked login keyring',
            shown => shown?.entries.length === 1 && shown.texts.some(t => t?.includes('login keyring')));
        if (unlock.warning)
            throw new Error(`the first prompt already warns: ${unlock.warning}`);
        await shot('25-keyring-unlock');

        for (const character of WRONG_PASSWORD)
            await key(Clutter.unicode_to_keysym(character.codePointAt(0)));
        const typed = dialog()?.entries[0]?.text;
        if (typed !== WRONG_PASSWORD)
            throw new Error(`the entry holds ${typed?.length ?? 'no'} characters, not the wrong password`);
        await key(Clutter.KEY_Return);
        await waitFor('no warning after a wrong password',
            shown => shown?.warning.includes('incorrect') && shown.entries[0]?.text === '');
        await shot('25b-keyring-wrong');
        await key(Clutter.KEY_Escape);
        await waitFor('Escape did not close the dialog', shown => !shown);

        clients.push(client('create'));
        const create = await waitFor('no dialog for the new keyring',
            shown => shown?.entries.length === 2 && shown.texts.some(t => t?.includes('Proof keyring')));
        if (create.warning)
            throw new Error(`the new keyring's prompt already warns: ${create.warning}`);
        await shot('25c-keyring-new');
        await key(Clutter.KEY_Escape);
        await waitFor('Escape did not close the new keyring\'s dialog', shown => !shown);
        print('GREF keyring prompt done');
    } catch (error) {
        printerr(`GREF keyring prompt error: ${error?.message ?? error}`);
        throw error;
    } finally {
        for (const process of clients)
            process.force_exit();
    }
}
