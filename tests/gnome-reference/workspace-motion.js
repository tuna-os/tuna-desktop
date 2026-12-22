// GNOME 51 keyboard workspace-switch reference for Tuna Desktop's P-AN-05 gate.
// Run as: gnome-shell --headless --virtual-monitor 1280x800 --automation-script workspace-motion.js
// (scripts/tuna-gnome-reference --workspace-motion). Writes
// OUT/workspace-motion.json and OUT/workspace-switch-<ms>.png.
//
// The frozen-transition sampler of overview-motion.js: every ease() GNOME
// issues while the switch runs is paused at once, then seeked to the same
// exact delay (Clutter.Timeline.advance plus the transition's own new-frame
// handler) before each screenshot. The switch is Super+Page_Down sent as
// real key events, so windowManager.js's keybinding handler and
// WorkspaceAnimationController run, not a bare activate().
//
// Sources relied on, gnome-shell tag 51.0 (js/ui/):
//   workspaceAnimation.js:14-15,194-214,284-301,448-498: spacing is 100 px,
//     MonitorGroup owns _container and progress, and animateSwitch eases
//     progress for 250 ms with EASE_OUT_CUBIC.
//   windowManager.js:555-569,1665-1677: the binding is
//     switch-to-workspace-down and a workspace switch calls animateSwitch.
//   windowManager.js:1137-1140,1665-1669: _shouldAnimate() is false while the
//     overview is open, and _switchWorkspace then completes without calling
//     animateSwitch. GNOME opens the overview at startup, so close it first.
//   windowManager.js:1869-1880: the switcher popup only shows while the
//     overview is hidden.
//   workspaceSwitcherPopup.js:93-121: display() arms a 600 ms hold timer
//     whose _onTimeout() fades the popup out and destroys it.
//   scripting.js:38-45,154-157: sleep() and disableHelperAutoExit().
//   environment.js:342-358: ease_property() is installed on Actor.
//   The swipe's held-finger input is not exercised by this keyboard capture.
import Clutter from 'gi://Clutter';
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Shell from 'gi://Shell';
import * as Config from 'resource:///org/gnome/shell/misc/config.js';
import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import * as Scripting from 'resource:///org/gnome/shell/ui/scripting.js';

Gio._promisify(Shell.Screenshot.prototype, 'screenshot');

const OUT = GLib.getenv('GREF_OUT') ?? '/out';
const DELAYS = [0, 31, 62, 125, 188, 250];
const WIDTH = 1280;
const EASE_PARAMS = new Set(['duration', 'mode', 'delay', 'repeatCount',
    'autoReverse', 'animationRequired', 'onComplete', 'onStopped']);
const MODES = Object.fromEntries(Object.entries(Clutter.AnimationMode)
    .filter(([k, v]) => typeof v === 'number' && k === k.toUpperCase())
    .map(([k, v]) => [v, k]));

// ---- Frozen-transition sampler -------------------------------------------
let armed = null;

function hold(target, names) {
    if (armed.closed)
        return;
    for (const name of names) {
        const transition = target.get_transition(name);
        if (!transition || armed.held.some(h => h.transition === transition))
            continue;
        transition.pause();
        armed.held.push({
            target, name, transition,
            duration: transition.get_duration(),
            mode: MODES[transition.get_progress_mode()] ?? transition.get_progress_mode(),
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
    for (const h of armed.held) {
        const at = Math.min(ms, h.duration);
        h.transition.advance(at);
        h.transition.emit('new-frame', at);
    }
    await paintTwice();
}

async function release() {
    for (const h of armed.held)
        h.transition.start();
    armed = null;
    await Scripting.sleep(1200);
}

// ---- Records ---------------------------------------------------------------
function walk(actor, visit) {
    visit(actor);
    for (const child of actor.get_children())
        walk(child, visit);
}

function record() {
    const groups = [];
    let popup = null;
    walk(global.stage, a => {
        const type = a.constructor.$gtype.name;
        if (/MonitorGroup/.test(type)) {
            const container = a._container ?? null;
            groups.push({
                type, progress: a.progress ?? null,
                x: a.x, translation_x: a.translation_x,
                container: container && {x: container.x, translation_x: container.translation_x},
                workspaces: (container ?? a).get_children().map(c => ({
                    type: c.constructor.$gtype.name, x: c.x, translation_x: c.translation_x,
                    clip: c.has_clip ? c.get_clip() : null,
                })),
            });
        } else if (/WorkspaceSwitcherPopup/.test(type) && a.mapped) {
            popup = {opacity: a.opacity, visible: a.visible};
        }
    });
    return {monitor_groups: groups, popup, active: global.workspace_manager.get_active_workspace_index()};
}

async function screenshot(name) {
    const file = Gio.File.new_for_path(`${OUT}/${name}.png`);
    const stream = file.replace(null, false, Gio.FileCreateFlags.NONE, null);
    await new Shell.Screenshot().screenshot(false, stream);
    stream.close(null);
    return `${name}.png`;
}

// ---- Fixture ---------------------------------------------------------------
const clients = [];
function spawnClient(index) {
    const command = `${GLib.get_tmp_dir()}/gref-ws-command-${index}.json`;
    GLib.file_set_contents(command, JSON.stringify({action: 'none', generation: 0}));
    const launcher = new Gio.SubprocessLauncher({flags: Gio.SubprocessFlags.NONE});
    launcher.setenv('TUNA_LIFECYCLE_COMMAND', command, true);
    launcher.setenv('GDK_BACKEND', 'wayland', true);
    clients.push(launcher.spawnv(['/usr/bin/python3', '/proof-lib/tuna-window-lifecycle-client.py']));
}

async function waitWindows(count) {
    for (let i = 0; i < 200; i++) {
        const actors = global.get_window_actors().filter(a => a.meta_window.get_title()?.startsWith('Lifecycle'));
        if (actors.length >= count)
            return actors;
        await Scripting.sleep(100);
    }
    throw new Error(`GREF workspace: ${count} client windows did not map`);
}

let keyboard = null;
async function chord(keys) {
    keyboard ??= global.stage.context.get_backend().get_default_seat()
        .create_virtual_device(Clutter.InputDeviceType.KEYBOARD_DEVICE);
    for (const key of keys) {
        keyboard.notify_keyval(GLib.get_monotonic_time(), key, Clutter.KeyState.PRESSED);
        await Scripting.sleep(80);
    }
    for (const key of [...keys].reverse()) {
        keyboard.notify_keyval(GLib.get_monotonic_time(), key, Clutter.KeyState.RELEASED);
        await Scripting.sleep(80);
    }
}

// Progress goes to stderr too: stdout may still be buffered when the session
// is killed, and the failure summary reads these lines from the log.
function progress(line) {
    print(line);
    printerr(line);
}

export async function run() {
    let stage = null;
    const enter = name => {
        stage = name;
        progress(`GREF workspace stage ${name}`);
    };
    const reference = {
        gnome_shell: Config.PACKAGE_VERSION,
        monitor: GLib.getenv('GREF_SIZE') ?? `${WIDTH}x800`,
        dynamic_workspaces: null,
        workspaces_only_on_primary: null,
        transitions: [],
        samples: [],
        settled: null,
    };
    const save = () => GLib.file_set_contents(`${OUT}/workspace-motion.json`, JSON.stringify(reference, null, 1));
    try {
        enter('fixture');
        await Scripting.disableHelperAutoExit();
        Main.overview.hide();
        await Scripting.sleep(2000);
        const settings = new Gio.Settings({schema_id: 'org.gnome.mutter'});
        settings.set_boolean('dynamic-workspaces', true);
        settings.set_boolean('workspaces-only-on-primary', true);
        reference.dynamic_workspaces = settings.get_boolean('dynamic-workspaces');
        reference.workspaces_only_on_primary = settings.get_boolean('workspaces-only-on-primary');
        await Scripting.sleep(1000);

        // The first client is mapped before the second; move that second
        // mapped window rather than relying on focus or duplicate titles.
        spawnClient(0);
        const [first] = await waitWindows(1);
        global.workspace_manager.get_workspace_by_index(0).activate(global.get_current_time());
        spawnClient(1);
        const actors = await waitWindows(2);
        const second = actors.find(a => a.meta_window !== first.meta_window);
        if (!second)
            throw new Error('second Lifecycle window did not map');
        second.meta_window.change_workspace_by_index(1, false);
        await Scripting.sleep(500);
        global.workspace_manager.get_workspace_by_index(0).activate(global.get_current_time());
        await Scripting.sleep(1500);
        const wm = global.workspace_manager;
        const active = wm.get_active_workspace_index();
        const windows = global.get_window_actors()
            .filter(a => a.meta_window.get_title()?.startsWith('Lifecycle'))
            .map(a => a.meta_window.get_workspace().index());
        progress(`GREF workspace fixture: active=${active} n_workspaces=${wm.n_workspaces} window_workspaces=${windows.join(',')} overview_visible=${Main.overview.visible}`);
        if (active !== 0 || wm.n_workspaces < 2 || windows.length !== 2 ||
            !windows.includes(0) || !windows.includes(1))
            throw new Error(`fixture wrong (active ${active}, n ${wm.n_workspaces}, windows ${windows.join(',')})`);
        if (Main.overview.visible)
            throw new Error('the overview is still open, so GNOME would skip the workspace slide');

        enter('switch');
        armed = {held: [], closed: false};
        await chord([Clutter.KEY_Super_L, Clutter.KEY_Page_Down]);
        for (let i = 0; i < 40 && armed.held.length === 0; i++)
            await Scripting.sleep(50);
        if (armed.held.length === 0)
            throw new Error('GNOME started no transition for Super+Page_Down');
        // Stop the popup's hold timer: the screenshots can outlast it, and its
        // fade-out would be held and sampled as if it were the fade-in.
        const popup = Main.wm._workspaceSwitcherPopup;
        if (!popup)
            throw new Error('GNOME showed no workspace switcher popup for Super+Page_Down');
        if (!popup._timeoutId)
            throw new Error('the workspace switcher popup began to fade out before it could be sampled');
        GLib.source_remove(popup._timeoutId);
        popup._timeoutId = 0;
        await Scripting.sleep(150); // companions GNOME issues a moment later
        reference.transitions = armed.held.map(h => ({
            target: h.target.constructor.$gtype.name, property: h.name,
            duration_ms: h.duration, mode: h.mode,
        }));
        armed.closed = true; // sample only the recorded transitions

        enter('sample');
        for (const ms of DELAYS) {
            await seek(ms);
            const png = await screenshot(`workspace-switch-${String(ms).padStart(4, '0')}`);
            const rec = record();
            const xs = rec.monitor_groups[0]?.workspaces.map(w => w.x) ?? [];
            const spacing = xs.length >= 2 ? Math.abs(xs[1] - xs[0]) - WIDTH : null;
            reference.samples.push({t_ms: ms, png, spacing, ...rec});
        }

        enter('settle');
        await release();
        popup._onTimeout(); // the hold timer's own fade-out and destroy
        await Scripting.sleep(500);
        reference.settled = {png: await screenshot('workspace-switch-settled'), ...record()};
        save();
        print('GREF workspace motion done');
    } catch (error) {
        reference.error = String(error?.message ?? error);
        reference.stage = stage;
        printerr(`GREF workspace error: ${reference.error}`);
        printerr(error?.stack ?? new Error(reference.error).stack);
        save();
        throw error;
    } finally {
        for (const client of clients) {
            if (!client.get_if_exited())
                client.force_exit();
        }
    }
}
