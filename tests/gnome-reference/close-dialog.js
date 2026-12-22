// GNOME 51 "not responding" dialog reference for Tuna Desktop's P-WM-11 pair.
// Run as: gnome-shell --headless --virtual-monitor 1280x800 --automation-script close-dialog.js
// (scripts/tuna-gnome-reference --close-dialog). Writes 24-close-dialog.png,
// .json (visible styled actors, as capture.js) and .state.json (windows).
//
// The dialog is GNOME's own: the client is held with SIGSTOP, Mutter pings its
// window and shows the dialog when the ping times out. Nothing here creates
// or shows it.
//
// Sources relied on, tag 51.0:
//   gnome-shell js/ui/closeDialog.js: vfunc_show() itself calls
//     window.check_alive(global.display.get_current_time_roundtrip()), so
//     MetaWindow.check_alive(timestamp) is introspected; the dialog is a
//     Dialog.Dialog with style class close-dialog on the window actor.
//   gnome-shell js/ui/dialog.js: the title is an St.Label and each button an
//     St.Button with its label.
//   mutter src/core/display.c meta_display_ping_window(): the ping times out
//     after org.gnome.mutter check-alive-timeout (5 s).
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Shell from 'gi://Shell';
import St from 'gi://St';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as Scripting from 'resource:///org/gnome/shell/ui/scripting.js';

Gio._promisify(Shell.Screenshot.prototype, 'screenshot');

const OUT = GLib.getenv('GREF_OUT') ?? '/out';
const STATE = '24-close-dialog';
const TITLE = 'Hung';
const COLOR = '#1a5fb4';
const SIGCONT = 18;
const SIGSTOP = 19;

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

function frameRect(win) {
    const r = win.get_frame_rect();
    return [r.x, r.y, r.width, r.height];
}

function windowState() {
    const focused = global.display.focus_window;
    return {
        active_workspace: global.workspace_manager.get_active_workspace_index(),
        focused: focused?.get_stable_sequence() ?? null,
        focused_title: focused?.get_title() ?? null,
        windows: global.get_window_actors().map(actor => {
            const win = actor.meta_window;
            return {id: win.get_stable_sequence(), title: win.get_title(),
                workspace: win.get_workspace().index(), maximized: win.get_maximize_flags(),
                rect: frameRect(win)};
        }),
    };
}

async function shot() {
    await Scripting.sleep(700);
    await Scripting.waitLeisure();
    const file = Gio.File.new_for_path(`${OUT}/${STATE}.png`);
    const stream = file.replace(null, false, Gio.FileCreateFlags.NONE, null);
    await new Shell.Screenshot().screenshot(false, stream);
    stream.close(null);
    GLib.file_set_contents(`${OUT}/${STATE}.json`, JSON.stringify(styledActors(), null, 1));
    GLib.file_set_contents(`${OUT}/${STATE}.state.json`, JSON.stringify(windowState(), null, 1));
}

// Mapped, focused and at the same place for a second.
async function settledWindow() {
    let last = null;
    let same = 0;
    for (let i = 0; i < 300; i++) {
        const win = global.get_window_actors()
            .find(a => a.mapped && a.meta_window.get_title() === TITLE)?.meta_window;
        const rect = win && global.display.focus_window === win ? frameRect(win).join() : null;
        same = rect !== null && rect === last ? same + 1 : 0;
        last = rect;
        if (same >= 10)
            return win;
        await Scripting.sleep(100);
    }
    throw new Error(`the ${TITLE} window did not map, take focus and settle in 30 s`);
}

function dialogShown() {
    const texts = [];
    walk(global.stage, actor => {
        if (!(actor instanceof St.Widget) || !actor.has_style_class_name('close-dialog') || !actor.mapped)
            return;
        walk(actor, child => {
            if (child instanceof St.Label)
                texts.push(child.text);
            else if (child instanceof St.Button)
                texts.push(child.label);
        });
    });
    return texts.some(t => t?.includes('Is Not Responding')) &&
        texts.includes('Force Quit') && texts.includes('Wait');
}

export async function run() {
    let client = null;
    try {
        await Scripting.disableHelperAutoExit();
        Main.overview.hide();
        await Scripting.sleep(1500);
        if (Main.overview.visible)
            throw new Error('the startup overview is still open');

        client = Gio.Subprocess.new(
            ['/usr/bin/python3', '/proof-lib/tuna-test-window.py', TITLE, COLOR],
            Gio.SubprocessFlags.NONE);
        const win = await settledWindow();
        if (dialogShown())
            throw new Error('a dialog shows for a window that still answers');

        client.send_signal(SIGSTOP);
        win.check_alive(global.display.get_current_time_roundtrip());
        for (let i = 0; i < 200 && !dialogShown(); i++)
            await Scripting.sleep(100);
        if (!dialogShown())
            throw new Error('no "Is Not Responding" dialog with Force Quit and Wait in 20 s');
        await shot();
        if (!dialogShown())
            throw new Error('the dialog went away while its frame was taken');
        print('GREF close dialog done');
    } catch (error) {
        printerr(`GREF close dialog error: ${error?.message ?? error}`);
        throw error;
    } finally {
        client?.send_signal(SIGCONT);
        client?.force_exit();
    }
}
