// GNOME 51 side of the P-ST-11 settings pairs (#365): the scenes of the Marlin
// V- gates, on GNOME Shell 51.
// Run as: gnome-shell --headless --virtual-monitor 1280x800 --automation-script settings-scenes.js
// (scripts/tuna-gnome-reference --settings-scenes; run.sh installs and serves
// settings-fixtures.py first). Writes OUT/settings-scenes.json and frames;
// scripts/tuna-settings-scenes-reference judges them against what each gate
// expects of Tuna Desktop. Only what GNOME drew or listed is recorded here.
//
// One thing is not real input: the accent scene opens GNOME's own tile preview
// (windowManager.js _showTilePreview) instead of holding a drag at the edge.
import GdkPixbuf from 'gi://GdkPixbuf';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Mtk from 'gi://Mtk';
import Shell from 'gi://Shell';
import St from 'gi://St';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as Scripting from 'resource:///org/gnome/shell/ui/scripting.js';
import * as BoxPointer from 'resource:///org/gnome/shell/ui/boxpointer.js';
import * as Config from 'resource:///org/gnome/shell/misc/config.js';

Gio._promisify(Shell.Screenshot.prototype, 'screenshot_stage_to_content');
Gio._promisify(Shell.Screenshot, 'composite_to_stream');

const OUT = GLib.getenv('GREF_OUT') ?? '/out';
// The V- gates' sample points (scripts/lib/vm_lockdown_gates.py LOCK_POINTS).
const CORNERS = [[10, 80], [10, 790], [1270, 790]];
const RECORD = {scenes: {}};

const settings = id => new Gio.Settings({schema_id: id});

function save() {
    GLib.file_set_contents(`${OUT}/settings-scenes.json`, JSON.stringify(RECORD, null, 1));
}

// The composed stage, which an ordinary screenshot blanks while locked.
async function frame(name) {
    const [content] = await new Shell.Screenshot().screenshot_stage_to_content();
    const texture = content.get_texture();
    const path = `${OUT}/${name}.png`;
    const stream = Gio.File.new_for_path(path).replace(null, false, Gio.FileCreateFlags.NONE, null);
    await Shell.Screenshot.composite_to_stream(texture, 0, 0,
        texture.get_width(), texture.get_height(), 1, null, 0, 0, 1, stream);
    stream.close(null);
    const image = GdkPixbuf.Pixbuf.new_from_file(path);
    return {pixels: image.get_pixels(), stride: image.get_rowstride(), channels: image.get_n_channels(),
        width: image.get_width(), height: image.get_height()};
}

async function sample(name, points) {
    const image = await frame(name);
    return points.map(([x, y]) => {
        const at = y * image.stride + x * image.channels;
        return [image.pixels[at], image.pixels[at + 1], image.pixels[at + 2]];
    });
}

async function magenta(name) {
    const {pixels, stride, channels, width, height} = await frame(name);
    let count = 0;
    for (let y = 0; y < height; y++) {
        for (let x = 0; x < width; x++) {
            const at = y * stride + x * channels;
            if (pixels[at] > 230 && pixels[at + 1] < 40 && pixels[at + 2] > 230)
                count++;
        }
    }
    return count;
}

// Past a wallpaper's 1 s crossfade and the lock's blur.
async function settle() {
    await Scripting.sleep(2500);
    await Scripting.waitLeisure();
}

function setColors(target, shading, primary, secondary) {
    target.set_string('color-shading-type', shading);
    target.set_string('primary-color', primary);
    target.set_string('secondary-color', secondary);
}

// One gate's scene: a failure is recorded and the next scene still runs.
async function scene(gate, body) {
    const record = RECORD.scenes[gate] = {};
    try {
        await body(record);
    } catch (error) {
        record.error = `${error?.message ?? error}`;
        printerr(`GREF settings scene ${gate} error: ${record.error}`);
    }
    save();
}

async function backgroundColors(record) {
    const background = settings('org.gnome.desktop.background');
    const keys = ['picture-options', 'color-shading-type', 'primary-color', 'secondary-color'];
    try {
        await settle();
        record.picture = await sample('background-picture', CORNERS);
        background.set_string('primary-color', '#ff00ff');
        await settle();
        record['picture-over-primary'] = await sample('background-picture-over-primary', CORNERS);
        background.set_string('picture-options', 'none');
        for (const [state, ...colors] of [
            ['solid', 'solid', '#ff0000', '#0000ff'],
            ['solid-secondary', 'solid', '#ff0000', '#00ff00'],
            ['solid-primary', 'solid', '#ffff00', '#00ff00'],
            ['horizontal', 'horizontal', '#ff0000', '#0000ff'],
            ['vertical', 'vertical', '#ff0000', '#0000ff'],
        ]) {
            setColors(background, ...colors);
            await settle();
            record[state] = await sample(`background-${state}`, CORNERS);
        }
    } finally {
        for (const key of keys)
            background.reset(key);
    }
}

async function accentColor(record) {
    const desktop = settings('org.gnome.desktop.interface');
    const before = global.get_window_actors().length;
    const client = Gio.Subprocess.new(['gnome-calculator'], Gio.SubprocessFlags.NONE);
    try {
        for (let i = 0; i < 200 && global.get_window_actors().length <= before; i++)
            await Scripting.sleep(100);
        const window = global.get_window_actors()[before]?.meta_window;
        if (!window)
            throw new Error('no window to preview a tile for');
        window.move_frame(true, 760, 120);
        await Scripting.sleep(1000);
        const tile = new Mtk.Rectangle({x: 0, y: 32, width: 640, height: 768});
        Main.wm._showTilePreview(global.window_manager, window, tile, 0);
        // Inside the preview, and on the desktop beside it.
        const points = [[20, 400], [1270, 790]];
        for (const [state, accent] of [['blue', 'blue'], ['red', 'red'], ['blue-again', 'blue']]) {
            desktop.set_string('accent-color', accent);
            await settle();
            record[state] = await sample(`accent-${state}`, points);
        }
    } finally {
        Main.wm._hideTilePreview();
        desktop.reset('accent-color');
        client.force_exit();
        await Scripting.sleep(1000);
    }
}

// The visible labels of the search results, top to bottom then left to right.
function resultLabels() {
    const found = [];
    const walk = actor => {
        if (!actor.visible)
            return;
        if (actor instanceof St.Label && actor.mapped && actor.text) {
            const [x, y] = actor.get_transformed_position();
            found.push({text: actor.text, x: Math.round(x), y: Math.round(y)});
        }
        for (const child of actor.get_children())
            walk(child);
    };
    walk(Main.overview._overview.controls._searchController);
    return found.sort((a, b) => a.y - b.y || a.x - b.x);
}

function asked() {
    const file = Gio.File.new_for_path(`${OUT}/search-calls.jsonl`);
    if (!file.query_exists(null))
        return [];
    const [, bytes] = file.load_contents(null);
    return new TextDecoder().decode(bytes).split('\n').filter(line => line).map(line => JSON.parse(line));
}

// A fresh search: what it shows after every provider answered, and who was asked.
async function search(query, name) {
    Main.overview.searchEntry.set_text('');
    await Scripting.sleep(1500);
    const earlier = asked().length;
    Main.overview.searchEntry.grab_key_focus();
    Main.overview.searchEntry.set_text(query);
    await Scripting.sleep(4500);
    await frame(name);
    return {labels: resultLabels(), asked: [...new Set(asked().slice(earlier)
        .filter(call => call.query === query).map(call => call.role))].sort()};
}

async function withOverview(body) {
    Main.overview.show();
    await Scripting.sleep(1500);
    try {
        await body();
    } finally {
        Main.overview.searchEntry.set_text('');
        Main.overview.hide();
        await Scripting.sleep(1500);
    }
}

async function sortOrder(record) {
    const providers = settings('org.gnome.desktop.search-providers');
    try {
        providers.set_strv('sort-order', ['tuna-ref-zlate.desktop']);
        await withOverview(async () => {
            record.search = await search('vmorder', 'search-sort-order');
        });
    } finally {
        providers.reset('sort-order');
    }
}

// `key` changed live in the open overview, between the same query before and after.
async function searchKey(record, key, query, change) {
    const providers = settings('org.gnome.desktop.search-providers');
    await withOverview(async () => {
        try {
            record.before = await search(query, `search-${key}-before`);
            change(providers);
            await Scripting.sleep(1500);
            record.changed = await search(query, `search-${key}-changed`);
            providers.reset(key);
            await Scripting.sleep(1500);
            record.restored = await search(query, `search-${key}-restored`);
        } finally {
            providers.reset(key);
        }
    });
}

async function iconTheme(record) {
    const desktop = settings('org.gnome.desktop.interface');
    await withOverview(async () => {
        try {
            Main.overview.searchEntry.set_text('vmicon');
            await Scripting.sleep(3000);
            record.labels = resultLabels();
            record.before = await magenta('icon-theme-before');
            desktop.set_string('icon-theme', 'TunaReferenceIcons');
            await settle();
            record.fixture = await magenta('icon-theme-fixture');
            desktop.reset('icon-theme');
            await settle();
            record.restored = await magenta('icon-theme-restored');
        } finally {
            desktop.reset('icon-theme');
        }
    });
}

// The lock curtain, lit: without gnome-settings-daemon it stays faded to black.
async function lock() {
    if (!Main.screenShield)
        throw new Error('GNOME made no screen shield, so it cannot lock (are the gdm and logind stubs up?)');
    Main.screenShield.lock(false);
    await Scripting.sleep(3000);
    Main.screenShield._shortLightbox?.lightOff(0);
    Main.screenShield._longLightbox?.lightOff(0);
    await Scripting.sleep(1000);
    if (!Main.screenShield.locked)
        throw new Error('the session did not lock');
}

async function unlock() {
    Main.screenShield?.deactivate(false);
    await Scripting.sleep(2000);
}

async function lockBackgroundColors(record) {
    const background = settings('org.gnome.desktop.background');
    const screensaver = settings('org.gnome.desktop.screensaver');
    const keys = ['picture-options', 'color-shading-type', 'primary-color', 'secondary-color'];
    try {
        // The desktop in magenta, to tell its colours from the lock screen's.
        background.set_string('picture-options', 'none');
        setColors(background, 'solid', '#ff00ff', '#ff00ff');
        screensaver.set_string('picture-options', 'none');
        setColors(screensaver, 'solid', '#ff0000', '#0000ff');
        await lock();
        for (const [state, ...colors] of [
            ['solid', 'solid', '#ff0000', '#0000ff'],
            ['solid-secondary', 'solid', '#ff0000', '#00ff00'],
            ['solid-primary', 'solid', '#ffff00', '#00ff00'],
            ['horizontal', 'horizontal', '#ff0000', '#0000ff'],
            ['vertical', 'vertical', '#ff0000', '#0000ff'],
        ]) {
            setColors(screensaver, ...colors);
            await settle();
            record[state] = await sample(`lock-${state}`, CORNERS);
        }
    } finally {
        await unlock();
        for (const key of keys) {
            background.reset(key);
            screensaver.reset(key);
        }
    }
}

// The rows of quick settings' power menu, which is GNOME's on the lock screen.
async function powerRows(name) {
    const quickSettings = Main.panel.statusArea.quickSettings;
    const system = quickSettings._system.quickSettingsItems[0];
    quickSettings.menu.open(BoxPointer.PopupAnimation.NONE);
    await Scripting.sleep(1000);
    const button = system.visible;
    if (button)
        system.menu.open(false);
    await Scripting.sleep(1000);
    const rows = [];
    const walk = actor => {
        if (!actor.visible)
            return;
        if (actor instanceof St.Label && actor.mapped && actor.text)
            rows.push(actor.text);
        for (const child of actor.get_children())
            walk(child);
    };
    if (button)
        walk(system.menu.actor);
    await frame(name);
    system.menu.close(false);
    quickSettings.menu.close(BoxPointer.PopupAnimation.NONE);
    await Scripting.sleep(500);
    return {button, rows};
}

async function lockPowerMenu(record) {
    const screensaver = settings('org.gnome.desktop.screensaver');
    try {
        record.unlocked = await powerRows('power-unlocked');
        await lock();
        record.default = await powerRows('power-default');
        screensaver.set_boolean('restart-enabled', true);
        await Scripting.sleep(1000);
        record.enabled = await powerRows('power-enabled');
        screensaver.reset('restart-enabled');
        await Scripting.sleep(1000);
        record.reset = await powerRows('power-reset');
    } finally {
        screensaver.reset('restart-enabled');
        await unlock();
    }
}

export async function run() {
    try {
        await Scripting.disableHelperAutoExit();
        RECORD.gnome_shell = Config.PACKAGE_VERSION;
        // run.sh turns external providers off for the other captures.
        settings('org.gnome.desktop.search-providers').set_boolean('disable-external', false);
        Main.overview.hide();
        await Scripting.sleep(2000);
        await scene('V-BACKGROUND-COLORS', backgroundColors);
        await scene('V-ACCENT-COLOR', accentColor);
        await scene('sort-order', sortOrder);
        await scene('V-SEARCH-DISABLE-EXTERNAL', record => searchKey(record, 'disable-external', 'vmdedup',
            providers => providers.set_boolean('disable-external', true)));
        await scene('V-SEARCH-ENABLED', record => searchKey(record, 'enabled', 'vmoptin',
            providers => providers.set_strv('enabled', ['tuna-ref-optin.desktop'])));
        await scene('V-ICON-THEME', iconTheme);
        // Last: they lock the session.
        await scene('V-LOCK-BACKGROUND-COLORS', lockBackgroundColors);
        await scene('V-LOCK-POWER-MENU', lockPowerMenu);
        print('GREF settings scenes done');
    } catch (error) {
        printerr(`GREF settings scenes error: ${error?.message ?? error}`);
        RECORD.error = `${error?.message ?? error}`;
        save();
        throw error;
    }
}
