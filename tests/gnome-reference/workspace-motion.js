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
//   windowManager.js   handleWorkspaceScroll / actionMoveWorkspace and the
//                      'switch-workspace' handler that calls
//                      WorkspaceAnimationController.animateSwitch.
//   workspaceAnimation.js  WorkspaceAnimationController.animateSwitch,
//                      MonitorGroup (a 'progress' property drives the
//                      container), WORKSPACE_SPACING.
//   workspaceSwitcherPopup.js  the popup's fade-in/out on its own actor.
// Open questions (line numbers and exact property names are NOT confirmed
// here; the capture records what the live actors report instead):
//   - which actor carries the slide at 51.0 (MonitorGroup 'progress' or its
//     container's translation_x): the sampler records both.
//   - the value of WORKSPACE_SPACING: it is a module constant that is not
//     exported, so it is derived below from the distance between two
//     workspace groups minus the monitor width.
//   - whether a held finger gesture can be driven without real pointer
//     input: not attempted; the swipe capture is still to do.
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

export async function run() {
    await Scripting.disableHelperAutoExit();
    const settings = new Gio.Settings({schema_id: 'org.gnome.mutter'});
    settings.set_boolean('dynamic-workspaces', true);
    settings.set_boolean('workspaces-only-on-primary', true);
    await Scripting.sleep(1000);

    // One window on workspace 0, one on workspace 1.
    spawnClient(0);
    await waitWindows(1);
    global.workspace_manager.get_workspace_by_index(0).activate(global.get_current_time());
    spawnClient(1);
    const actors = await waitWindows(2);
    const second = actors.map(a => a.meta_window).find(w => w.get_workspace().index() === 0 &&
        w !== global.display.focus_window) ?? actors[1].meta_window;
    second.change_workspace_by_index(1, false);
    await Scripting.sleep(500);
    global.workspace_manager.get_workspace_by_index(0).activate(global.get_current_time());
    await Scripting.sleep(1500);
    const wm = global.workspace_manager;
    if (wm.get_active_workspace_index() !== 0 || wm.n_workspaces < 2)
        throw new Error(`GREF workspace: fixture wrong (active ${wm.get_active_workspace_index()}, n ${wm.n_workspaces})`);

    const reference = {
        gnome_shell: Config.PACKAGE_VERSION,
        monitor: GLib.getenv('GREF_SIZE') ?? `${WIDTH}x800`,
        dynamic_workspaces: settings.get_boolean('dynamic-workspaces'),
        workspaces_only_on_primary: settings.get_boolean('workspaces-only-on-primary'),
        transitions: [],
        samples: [],
        settled: null,
    };
    const save = () => GLib.file_set_contents(`${OUT}/workspace-motion.json`, JSON.stringify(reference, null, 1));

    armed = {held: []};
    await chord([Clutter.KEY_Super_L, Clutter.KEY_Page_Down]);
    for (let i = 0; i < 40 && armed.held.length === 0; i++)
        await Scripting.sleep(50);
    if (armed.held.length === 0)
        throw new Error('GREF workspace: GNOME started no transition for Super+Page_Down');
    await Scripting.sleep(150); // companions GNOME issues a moment later
    reference.transitions = armed.held.map(h => ({
        target: h.target.constructor.$gtype.name, property: h.name,
        duration_ms: h.duration, mode: h.mode,
    }));
    for (const ms of DELAYS) {
        await seek(ms);
        const png = await screenshot(`workspace-switch-${String(ms).padStart(4, '0')}`);
        const rec = record();
        // WORKSPACE_SPACING is not exported: the gap between two workspace
        // groups in a monitor group, less the monitor width.
        const xs = rec.monitor_groups[0]?.workspaces.map(w => w.x) ?? [];
        const spacing = xs.length >= 2 ? Math.abs(xs[1] - xs[0]) - WIDTH : null;
        reference.samples.push({t_ms: ms, png, spacing, ...rec});
    }
    await release();
    reference.settled = {png: await screenshot('workspace-switch-settled'), ...record()};
    save();
    for (const client of clients)
        client.force_exit();
    print('GREF workspace motion done');
}
