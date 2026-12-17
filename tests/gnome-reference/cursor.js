// GNOME 51 cursor sprites for Tuna Desktop's cursor parity proof (#1523).
// Run as: gnome-shell --headless --virtual-monitor 1920x1200 --automation-script cursor.js
// For each shape at monitor scale 1 and 2, sets the stage cursor and
// writes the sprite GNOME Shell's StCursor rendered (librsvg, the bundled
// Adwaita cursors_scalable theme) as OUT/cursor-<shape>-<scale>.png, with
// its hotspot and size in OUT/cursor-<shape>-<scale>.json.
import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Shell from 'gi://Shell';
import * as Scripting from 'resource:///org/gnome/shell/ui/scripting.js';

Gio._promisify(Shell.Screenshot, 'composite_to_stream');
Gio._promisify(Gio.DBusConnection.prototype, 'call');

const OUT = GLib.getenv('GREF_OUT') ?? '/out';

// Shape name (as Tuna's proof names it) and the Clutter cursor type that
// clutter_cursor_type_to_name maps to the same cursors_scalable entry.
const SHAPES = [
    ['default', 'DEFAULT'],
    ['text', 'TEXT'],
    ['pointer', 'POINTER'],
    ['wait', 'WAIT'],
    ['ew-resize', 'EW_RESIZE'],
    ['ns-resize', 'NS_RESIZE'],
    ['nwse-resize', 'NWSE_RESIZE'],
    ['nesw-resize', 'NESW_RESIZE'],
    ['move', 'MOVE'],
    ['crosshair', 'CROSSHAIR'],
    ['not-allowed', 'NOT_ALLOWED'],
];

async function setScale(scale) {
    const bus = Gio.DBus.session;
    const call = (method, params) => bus.call('org.gnome.Mutter.DisplayConfig',
        '/org/gnome/Mutter/DisplayConfig', 'org.gnome.Mutter.DisplayConfig',
        method, params, null, Gio.DBusCallFlags.NONE, -1, null);
    const state = (await call('GetCurrentState', null)).deepUnpack();
    const [serial, monitors] = state;
    const [[connector], modes] = monitors[0];
    const mode = modes.find(m => m[6]['is-current']?.unpack()) ?? modes[0];
    await call('ApplyMonitorsConfig', new GLib.Variant('(uua(iiduba(ssa{sv}))a{sv})', [
        serial, 1, [[0, 0, scale, 0, true, [[connector, mode[0], {}]]]], {},
    ]));
    await Scripting.sleep(1500);
}

async function capture(pointer, scale) {
    const tracker = global.backend.get_cursor_tracker();
    for (const [name, type] of SHAPES) {
        global.stage.set_cursor_type(Clutter.CursorType[type]);
        // Nudge the pointer so the renderer re-prepares the sprite at the
        // monitor's scale.
        pointer.notify_absolute_motion(GLib.get_monotonic_time(), 401, 301);
        await Scripting.sleep(150);
        pointer.notify_absolute_motion(GLib.get_monotonic_time(), 400, 300);
        await Scripting.sleep(350);
        const sprite = tracker.get_sprite();
        if (!sprite) {
            print(`GREF cursor ${name}@${scale}: no sprite`);
            continue;
        }
        const [hotX, hotY] = tracker.get_hot();
        const w = sprite.get_width(), h = sprite.get_height();
        const base = `${OUT}/cursor-${name}-${scale}`;
        const file = Gio.File.new_for_path(`${base}.png`);
        const stream = file.replace(null, false, Gio.FileCreateFlags.NONE, null);
        await Shell.Screenshot.composite_to_stream(sprite, 0, 0, w, h, 1, null, 0, 0, 1, stream);
        stream.close(null);
        GLib.file_set_contents(`${base}.json`, JSON.stringify({
            shape: name, scale, width: w, height: h, hot: [hotX, hotY],
            sprite_scale: tracker.get_scale(),
        }));
        print(`GREF cursor ${name}@${scale} ${w}x${h} hot ${hotX},${hotY}`);
    }
}

export async function run() {
    await Scripting.disableHelperAutoExit();
    await Scripting.sleep(1500);
    const seat = global.stage.context.get_backend().get_default_seat();
    const pointer = seat.create_virtual_device(Clutter.InputDeviceType.POINTER_DEVICE);
    pointer.notify_absolute_motion(GLib.get_monotonic_time(), 400, 300);
    await Scripting.sleep(500);
    for (const scale of [1, 2]) {
        await setScale(scale);
        await capture(pointer, scale);
    }
    print('GREF cursor done');
}

export function finish() {
}
