// GNOME 51 IBus candidate popup, for P-IN-01.
// Run as: gnome-shell --headless --virtual-monitor 1280x800 --automation-script ibus-candidates.js
// (scripts/tuna-gnome-reference --ibus-candidates). Writes
// OUT/ibus-candidates.json and OUT/ibus-candidates.png. A capture that fails
// writes only its stage and error there.
//
// The popup is GNOME's own: GNOME Shell starts ibus-daemon and owns the IBus
// panel, the proof engine (scripts/lib/tuna-ibus-test-engine.py) composes in a
// GTK 4 entry over text-input-v3, and "ni" from a virtual keyboard makes it
// send three candidates. Nothing here creates, fills or shows the popup.
//
// Sources relied on, tag 51.0:
//   gnome-shell js/misc/ibusManager.js: getIBusManager() holds _candidatePopup;
//     _ready once the engines are listed and the panel name is owned;
//     _currentEngineName follows IBus's global-engine-changed.
//   gnome-shell js/ui/status/keyboard.js: on `ready` the default source selects
//     its xkb: engine, so the proof engine must only be selected after that.
//   gnome-shell js/ui/ibusCandidatePopup.js: the BoxPointer, its _dummyCursor
//     (the caret it points at), and the _candidateArea's boxes and buttons.
//   gnome-shell js/misc/inputMethod.js: currentFocus is set while a client's
//     text input has focus.
//   gnome-shell data/theme/gnome-shell-sass/widgets/_ibus-popup.scss and
//     _popovers.scss: the styles recorded.
import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Shell from 'gi://Shell';
import St from 'gi://St';
import * as Config from 'resource:///org/gnome/shell/misc/config.js';
import {getIBusManager} from 'resource:///org/gnome/shell/misc/ibusManager.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as Scripting from 'resource:///org/gnome/shell/ui/scripting.js';

Gio._promisify(Shell.Screenshot.prototype, 'screenshot');

const OUT = GLib.getenv('GREF_OUT') ?? '/out';
const ENGINE = 'tuna-test';
const ENGINE_LOG = `${OUT}/ibus-engine.log`;
const TITLE = 'Candidates';
const CANDIDATES = ['你', '尼', '泥'];
const SIDES = {TOP: St.Side.TOP, RIGHT: St.Side.RIGHT, BOTTOM: St.Side.BOTTOM, LEFT: St.Side.LEFT};

// Progress goes to stderr too, as in pointer-a11y.js: stdout may still be
// buffered when the session is killed.
function progress(line) {
    print(line);
    printerr(line);
}

async function waitFor(what, ready, ms) {
    for (let waited = 0; waited < ms; waited += 100) {
        if (ready())
            return;
        await Scripting.sleep(100);
    }
    throw new Error(`timed out waiting for ${what}`);
}

// ---- Fixture ---------------------------------------------------------------
function spawn(argv, {env = {}, stdout = null} = {}) {
    const launcher = new Gio.SubprocessLauncher({flags: Gio.SubprocessFlags.NONE});
    for (const [name, value] of Object.entries(env))
        launcher.setenv(name, value, true);
    if (stdout)
        launcher.set_stdout_file_path(stdout);
    return launcher.spawnv(argv);
}

// Whether the process runs; its identifier goes when it has exited.
function alive(process, what) {
    if (process.get_identifier() === null)
        throw new Error(`${what} exited`);
    return true;
}

function engineReady() {
    let text;
    try {
        text = new TextDecoder().decode(GLib.file_get_contents(ENGINE_LOG)[1]);
    } catch {
        return false;
    }
    return text.split('\n').includes('tuna-ibus-test-engine: ready');
}

const clientWindow = () => global.get_window_actors()
    .find(a => a.mapped && a.meta_window.get_title() === TITLE)?.meta_window;

let keyboard = null;
async function type(keys) {
    keyboard ??= global.stage.context.get_backend().get_default_seat()
        .create_virtual_device(Clutter.InputDeviceType.KEYBOARD_DEVICE);
    for (const key of keys) {
        for (const state of [Clutter.KeyState.PRESSED, Clutter.KeyState.RELEASED]) {
            keyboard.notify_keyval(GLib.get_monotonic_time(), key, state);
            await Scripting.sleep(80);
        }
    }
}

// ---- Records ---------------------------------------------------------------
function rect(actor) {
    return [...actor.get_transformed_position(), ...actor.get_transformed_size()];
}

const padding = node => Object.values(SIDES).map(side => node.get_padding(side));
const color = node => node.get_foreground_color().to_string();
const background = node => node.get_background_color().to_string();
const font = node => node.get_font().to_string();
const radius = node => node.get_border_radius(St.Corner.TOPLEFT);

const shownBoxes = area => area._candidateBoxes.filter(box => box.visible);
const shownTexts = popup => shownBoxes(popup._candidateArea).map(box => box._candidateLabel.text);

function record(popup) {
    const content = popup.bin.get_child();
    const area = popup._candidateArea;
    const boxes = shownBoxes(area);
    const caret = rect(popup._dummyCursor);
    const candidates = boxes.map(box => ({
        label: box._indexLabel.text,
        text: box._candidateLabel.text,
        selected: box.has_style_pseudo_class('selected'),
        rect: rect(box), label_rect: rect(box._indexLabel), text_rect: rect(box._candidateLabel),
        // Not zero without a font for the hanzi: the frame would show boxes.
        unknown_glyphs: box._candidateLabel.clutter_text.get_layout().get_unknown_glyphs_count(),
    }));
    const selected = candidates.findIndex(c => c.selected);
    const plain = candidates.findIndex(c => !c.selected);
    if (selected < 0 || plain < 0)
        throw new Error('the popup does not show both a selected and a plain row');
    const node = actor => actor.get_theme_node();
    return {
        caret,
        // rect is the drawn box; the box pointer around it adds -arrow-rise.
        popup: {
            rect: rect(content), boxpointer_rect: rect(popup),
            arrow_side: Object.keys(SIDES).find(name => SIDES[name] === popup._arrowSide),
        },
        gap: rect(content)[1] - (caret[1] + caret[3]),
        orientation: area.orientation === Clutter.Orientation.VERTICAL ? 'vertical' : 'horizontal',
        selected_row: selected,
        candidates,
        page_buttons: {visible: area._buttonBox.visible},
        style: {
            boxpointer: {arrow_rise: node(popup).get_length('-arrow-rise')},
            content: {
                padding: padding(node(content)), spacing: node(content).get_length('spacing'),
                border_width: node(content).get_border_width(St.Side.TOP),
                border_radius: radius(node(content)), background_color: background(node(content)),
            },
            row: {padding: padding(node(boxes[plain])), border_radius: radius(node(boxes[plain]))},
            selected_row: {background_color: background(node(boxes[selected])), color: color(node(boxes[selected]))},
            index_label: {
                padding: padding(node(boxes[plain]._indexLabel)),
                font: font(node(boxes[plain]._indexLabel)), color: color(node(boxes[plain]._indexLabel)),
            },
            candidate_label: {
                font: font(node(boxes[plain]._candidateLabel)), color: color(node(boxes[plain]._candidateLabel)),
            },
        },
    };
}

// The record once it has stayed the same for a second: the caret follows the
// preedit, and may reach the popup after the candidates do.
async function settledRecord(popup) {
    let last = null;
    let same = 0;
    for (let i = 0; i < 100; i++) {
        const now = JSON.stringify(record(popup));
        same = now === last ? same + 1 : 0;
        last = now;
        if (same >= 10)
            return last;
        await Scripting.sleep(100);
    }
    throw new Error('the candidate popup did not settle in 10 s');
}

async function screenshot(name) {
    const file = Gio.File.new_for_path(`${OUT}/${name}.png`);
    const stream = file.replace(null, false, Gio.FileCreateFlags.NONE, null);
    await new Shell.Screenshot().screenshot(false, stream);
    stream.close(null);
    return `${name}.png`;
}

export async function run() {
    let stage = null;
    const processes = [];
    const enter = name => {
        stage = name;
        progress(`GREF ibus candidates stage ${name}`);
    };
    const save = value => GLib.file_set_contents(`${OUT}/ibus-candidates.json`, JSON.stringify(value, null, 1));
    try {
        enter('fixture');
        await Scripting.disableHelperAutoExit();
        Main.overview.hide();
        await Scripting.sleep(1500);
        if (Main.overview.visible)
            throw new Error('the startup overview is still open');

        enter('ibus');
        const manager = getIBusManager();
        const popup = manager._candidatePopup;
        await waitFor("GNOME Shell's IBus panel and its default xkb engine",
            () => manager._ready && manager._currentEngineName?.startsWith('xkb:'), 30000);

        enter('engine');
        // An earlier attempt's ready line must not count.
        GLib.file_set_contents(ENGINE_LOG, '');
        const engine = spawn(['/usr/bin/python3', '/proof-lib/tuna-ibus-test-engine.py'], {stdout: ENGINE_LOG});
        processes.push(engine);
        await waitFor(`the proof engine's ready line and GNOME Shell to see ${ENGINE}`,
            () => alive(engine, 'the proof engine') && engineReady() && manager._currentEngineName === ENGINE, 20000);

        enter('client');
        const client = spawn(['/usr/bin/python3', '/gref/ibus-client.py', TITLE],
            {env: {GDK_BACKEND: 'wayland', GTK_IM_MODULE: 'wayland'}});
        processes.push(client);
        await waitFor("the entry's window to take focus and use GNOME Shell's input method", () => {
            const win = clientWindow();
            return alive(client, 'the client') && win && global.display.focus_window === win &&
                Main.inputMethod.currentFocus !== null;
        }, 30000);
        await Scripting.sleep(1000);

        enter('popup');
        if (popup.mapped)
            throw new Error('the candidate popup shows before anything was typed');
        await type([Clutter.KEY_n, Clutter.KEY_i]);
        await waitFor("GNOME's candidate popup", () => popup.mapped, 10000);

        enter('candidates');
        const expected = CANDIDATES.join();
        for (let i = 0; i < 50 && shownTexts(popup).join() !== expected; i++)
            await Scripting.sleep(100);
        if (shownTexts(popup).join() !== expected)
            throw new Error(`the popup shows ${shownTexts(popup).join()} and not ${expected}`);

        enter('record');
        const settled = await settledRecord(popup);
        await Scripting.waitLeisure();
        const png = await screenshot('ibus-candidates');
        if (!popup.mapped || JSON.stringify(record(popup)) !== settled)
            throw new Error('the candidate popup changed while its frame was taken');
        const frame = clientWindow().get_frame_rect();
        const monitor = Main.layoutManager.primaryMonitor;
        save({
            gnome_shell: Config.PACKAGE_VERSION,
            monitor: [monitor.width, monitor.height],
            accent_color: new Gio.Settings({schema_id: 'org.gnome.desktop.interface'}).get_string('accent-color'),
            engine: manager._currentEngineName,
            client: {title: TITLE, rect: [frame.x, frame.y, frame.width, frame.height]},
            png,
            ...JSON.parse(settled),
        });
        progress('GREF ibus candidates done');
    } catch (error) {
        const message = String(error?.message ?? error);
        printerr(`GREF ibus candidates error: ${message}`);
        printerr(error?.stack ?? '');
        save({gnome_shell: Config.PACKAGE_VERSION, stage, error: message});
        throw error;
    } finally {
        // The client first, so no text input is left on a dead engine.
        for (const process of processes.reverse())
            process.force_exit();
        keyboard = null;
        await Scripting.sleep(500);
    }
}
