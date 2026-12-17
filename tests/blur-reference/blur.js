// GNOME 51 side of the rounded-blur parity gate (scripts/tuna-blur-parity).
// Run as: gnome-shell --headless --virtual-monitor 1920x1200 --automation-script blur.js
// At each scale in GREF_BLUR_SCALES the monitor is set to it (gdctl), the
// GTK 4.24 stripes and frost clients (blur-client.py) map, and the shell
// writes OUT/gnome-<scale>.png, OUT/gnome-<scale>.json (the frost
// window's buffer rectangle and the monitor's scale) and
// OUT/gnome-<scale>-frost.log (the frost client's WAYLAND_DEBUG, which
// carries the blur region GTK sent).
//
// The picture is the monitor's own frame, as a screen cast of it
// (org.gnome.Mutter.ScreenCast RecordMonitor, through PipeWire) hands it
// out: Shell.Screenshot paints the stage again into an offscreen buffer,
// and at a fractional scale that repaint draws the background blur from
// the wrong part of the frame (OUT/gnome-<scale>-screenshot.png keeps it
// for the record), so it is not what GNOME shows.
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Shell from 'gi://Shell';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as Scripting from 'resource:///org/gnome/shell/ui/scripting.js';

Gio._promisify(Shell.Screenshot.prototype, 'screenshot');
Gio._promisify(Gio.Subprocess.prototype, 'communicate_utf8_async', 'communicate_utf8_finish');
Gio._promisify(Gio.Subprocess.prototype, 'wait_async', 'wait_finish');

const OUT = GLib.getenv('GREF_OUT') ?? '/out';
const CLIENT = '/bref/blur-client.py';

// One frame of the monitor, as a screen cast streams it (cast-shot.py),
// written to PNG. A cast sends frames as the stage repaints: repaint
// until it has one.
async function castShot(png) {
    const proc = Gio.Subprocess.new(['/usr/bin/python3', '/bref/cast-shot.py', png],
        Gio.SubprocessFlags.NONE);
    let done = false;
    proc.wait_async(null).then(() => (done = true));
    for (let t = 0; t < 400 && !done; t++) {
        global.stage.queue_redraw();
        await Scripting.sleep(100);
    }
    if (!done || !proc.get_successful())
        throw new Error(`no screen cast frame for ${png}`);
}

async function run_(argv) {
    const proc = Gio.Subprocess.new(argv,
        Gio.SubprocessFlags.STDOUT_PIPE | Gio.SubprocessFlags.STDERR_MERGE);
    const [out] = await proc.communicate_utf8_async(null, null);
    print(`GREF ${argv.join(' ')}: ${out.trim()}`);
    if (!proc.get_successful())
        throw new Error(`${argv[0]} failed`);
}

function frostWindow() {
    return global.get_window_actors()
        .map(actor => actor.meta_window)
        .find(win => win.get_gtk_application_id() === 'org.tuna.BlurProbe.Frost');
}

function client(kind, log) {
    const launcher = new Gio.SubprocessLauncher({flags: Gio.SubprocessFlags.NONE});
    launcher.setenv('GSK_RENDERER', 'gl', true);
    if (log) {
        launcher.setenv('WAYLAND_DEBUG', 'client', true);
        launcher.set_stderr_file_path(log);
    }
    return launcher.spawnv(['/usr/bin/python3', CLIENT, kind]);
}

async function capture(scale) {
    const name = `gnome-${scale}`;
    await run_(['gdctl', 'set', '--logical-monitor', '--primary', '--monitor', 'Meta-0',
        '--scale', scale]);
    await Scripting.sleep(1500);
    const stripes = client('stripes', null);
    for (let t = 0; t < 100 && global.get_window_actors().length < 1; t++)
        await Scripting.sleep(100);
    await Scripting.sleep(1500);
    const frost = client('frost', `${OUT}/${name}-frost.log`);
    for (let t = 0; t < 100 && !frostWindow(); t++)
        await Scripting.sleep(100);
    await Scripting.sleep(2000);
    await Scripting.waitLeisure();
    const win = frostWindow();
    const rect = win.get_buffer_rect();
    const monitor = global.display.get_monitor_scale(win.get_monitor());
    await castShot(`${OUT}/${name}.png`);
    const file = Gio.File.new_for_path(`${OUT}/${name}-screenshot.png`);
    const stream = file.replace(null, false, Gio.FileCreateFlags.NONE, null);
    await new Shell.Screenshot().screenshot(false, stream);
    stream.close(null);
    GLib.file_set_contents(`${OUT}/${name}.json`, JSON.stringify({
        scale: monitor,
        focused: global.display.focus_window === win,
        frost_buffer_rect: [rect.x, rect.y, rect.width, rect.height],
    }, null, 1));
    print(`GREF captured ${name}`);
    frost.force_exit();
    stripes.force_exit();
    await frost.wait_async(null);
    await stripes.wait_async(null);
    await Scripting.sleep(1000);
}

export async function run() {
    await Scripting.disableHelperAutoExit();
    Main.overview.hide();
    await Scripting.sleep(1500);
    await run_(['gdctl', 'show']);
    for (const scale of (GLib.getenv('GREF_BLUR_SCALES') ?? '1 1.25 1.5').split(' '))
        await capture(scale);
    print('GREF blur done');
}
