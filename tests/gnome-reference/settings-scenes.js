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

function pick(image, points) {
    return points.map(([x, y]) => {
        const at = y * image.stride + x * image.channels;
        return [image.pixels[at], image.pixels[at + 1], image.pixels[at + 2]];
    });
}

async function sample(name, points) {
    return pick(await frame(name), points);
}

// The V-ICON-THEME gate's measure (vm_search_gates.py magenta): the side of the
// largest solid magenta square in `rect`, and its magenta pixels.
function solidMagenta({pixels, stride, channels, width, height}, [left, top, w, h]) {
    let side = 0, total = 0, above = new Array(w + 1).fill(0);
    for (let y = Math.max(top, 0); y < Math.min(top + h, height); y++) {
        // Each entry is the side of the solid square ending at that pixel.
        const row = new Array(w + 1).fill(0);
        for (let column = 1; column <= w; column++) {
            const x = left + column - 1;
            const at = y * stride + x * channels;
            if (x >= 0 && x < width && pixels[at] >= 230 && pixels[at + 1] <= 25 && pixels[at + 2] >= 230) {
                row[column] = 1 + Math.min(above[column - 1], above[column], row[column - 1]);
                side = Math.max(side, row[column]);
                total++;
            }
        }
        above = row;
    }
    return {side, total};
}

// White pixels below the top panel: the lock screen's clock and hint.
function litPixels({pixels, stride, channels, width, height}) {
    let count = 0;
    for (let y = 40; y < height; y++) {
        for (let x = 0; x < width; x++) {
            const at = y * stride + x * channels;
            if (pixels[at] > 200 && pixels[at + 1] > 200 && pixels[at + 2] > 200)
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
        // What GNOME paints in the picture's place if it never loads.
        record.primary = background.get_string('primary-color');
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
        for (const key of keys)
            background.reset(key);
        await settle();
        record.restored = await sample('background-restored', CORNERS);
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
        // Inside the preview, and on the desktop beside it.
        const points = [[20, 400], [1270, 790]];
        await settle();
        record.baseline = await sample('accent-baseline', points);
        const tile = new Mtk.Rectangle({x: 0, y: 32, width: 640, height: 768});
        Main.wm._showTilePreview(global.window_manager, window, tile, 0);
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
            const [w, h] = actor.get_transformed_size();
            found.push({text: actor.text, x: Math.round(x), y: Math.round(y), w: Math.round(w), h: Math.round(h)});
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
            // Every query so far, so no earlier search had it on either.
            record.earlier_optin = asked().filter(call => call.role === 'optin').length;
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

// The rectangle of the result tile labelled `name`: its nearest button.
function tileRect(name) {
    const find = actor => {
        if (!actor.visible)
            return null;
        if (actor instanceof St.Label && actor.mapped && actor.text === name) {
            let tile = actor;
            while (tile && !(tile instanceof St.Button))
                tile = tile.get_parent();
            return tile;
        }
        for (const child of actor.get_children()) {
            const found = find(child);
            if (found)
                return found;
        }
        return null;
    };
    const tile = find(Main.overview._overview.controls._searchController);
    if (!tile)
        throw new Error(`no result tile ${name}`);
    return [...tile.get_transformed_position(), ...tile.get_transformed_size()].map(Math.round);
}

// The magenta inside the app's tile, which must still be there to be measured.
async function tileMagenta(name) {
    const image = await frame(name);
    const tile = tileRect('Vmicon Tile');
    return {...solidMagenta(image, tile), tile};
}

async function iconTheme(record) {
    const desktop = settings('org.gnome.desktop.interface');
    await withOverview(async () => {
        try {
            Main.overview.searchEntry.set_text('vmicon');
            await Scripting.sleep(3000);
            record.labels = resultLabels();
            record.before = await tileMagenta('icon-theme-before');
            desktop.set_string('icon-theme', 'TunaReferenceIcons');
            await settle();
            record.fixture = await tileMagenta('icon-theme-fixture');
            desktop.reset('icon-theme');
            await settle();
            record.restored = await tileMagenta('icon-theme-restored');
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

function stillLocked(when) {
    if (!Main.screenShield.locked)
        throw new Error(`the session did not stay locked through ${when}`);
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
            const image = await frame(`lock-${state}`);
            record[state] = pick(image, CORNERS);
            record.lit = {...record.lit, [state]: litPixels(image)};
            stillLocked(state);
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
    const open = quickSettings.menu.isOpen;
    // The system row's menu belongs to its Power button, which shows only when
    // it has something to offer.
    const shutdown = system.menu.sourceActor;
    if (shutdown?.icon_name !== 'system-shutdown-symbolic')
        throw new Error('quick settings has no Power button to look for');
    const button = shutdown.visible && shutdown.mapped;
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
    return {open, button, rows};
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
        stillLocked('the power menu');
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
