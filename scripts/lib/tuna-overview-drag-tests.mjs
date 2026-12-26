// tests/gnome-reference/overview-drag.js run against a fake GNOME with a made-up
// drag: NOT GNOME output. Its transitions move only when seeked or released.
// Usage: node tuna-overview-drag-tests.mjs SCRIPT OUT
import assert from 'node:assert/strict';
import {readFileSync, writeFileSync} from 'node:fs';

const source = readFileSync(process.argv[2], 'utf8')
    .replace(/^import .*;$/gm, '').replace(/^export /gm, '');
const out = process.argv[3];
const TIMES = [0, 50, 100, 125, 150, 200, 250, 300];
const REVERT_TIMES = [0, 125, 250, 375, 500, 625, 750, 813, 875, 900];

// `drags` false: the preview never reacts to the pressed pointer. `scales`
// false: a drag starts but eases nothing on the preview. `reverts` false: a
// release over another preview cancels without asking the workspace. `drifts`:
// the pointer rests where it was put until a long sleep, after which a press
// lands at y 0 unless a motion came in between, as in run 52020152198.
// `misses`: that many presses land at y 0 whatever came before.
function load({drags = true, scales = true, reverts = true, drifts = false, misses = 0} = {}) {
    const stdout = [];
    const stderr = [];
    const buttons = [];
    let saved = null;

    class Transition {
        constructor(target, name, to, duration, mode, onComplete) {
            const key = name.replaceAll('-', '_');
            Object.assign(this, {target, name, key, to, duration, mode, onComplete,
                from: target[key], elapsed: 0, paused: false});
        }
        pause() { this.paused = true; }
        get_duration() { return this.duration; }
        get_delay() { return 0; }
        get_progress_mode() { return this.mode; }
        advance(ms) {
            assert(this.paused && ms >= 0 && ms <= this.duration, `seeked to ${ms}`);
            this.elapsed = ms;
        }
        emit(signal, ms) {
            assert.deepEqual([signal, ms], ['new-frame', this.elapsed]);
            this.target[this.key] = this.from + (this.to - this.from) * ms / this.duration;
        }
        start() {
            this.target[this.key] = this.to;
            this.target.transitions.delete(this.name);
            this.onComplete?.();
        }
    }
    class Actor {
        static $gtype = {name: 'FakeActor'};
        transitions = new Map();
        visible = true;
        opacity = 255;
        x = 100;
        y = 200;
        scale_x = 1;
        scale_y = 1;
        children = [];
        get_children() { return this.children; }
        get_parent() { return this.parent ?? null; }
        get_actions() { return this.actions ?? []; }
        get_transition(name) { return this.transitions.get(name) ?? null; }
        get_paint_opacity() { return this.opacity; }
        get_transformed_position() { return [this.x, this.y]; }
        get_transformed_size() { return [400 * this.scale_x, 300 * this.scale_y]; }
        ease({duration, mode, onStopped, ...props}) {
            const names = Object.keys(props);
            for (const name of names.map(n => n.replaceAll('_', '-'))) {
                this.transitions.set(name, new Transition(this, name, props[name.replaceAll('-', '_')],
                    duration, mode, name === names[0] ? onStopped : null));
            }
        }
        ease_property() {}
    }

    const dash = new Actor();
    const strip = new Actor();
    class Preview extends Actor {
        static $gtype = {name: 'Fake_WindowPreview'};
        inDrag = false;
        window_container = new Actor();
        contains(actor) { return actor === this || actor === this.window_container; }
    }
    const preview = new Preview();
    const other = new Preview();
    other.window_container.x = 600;
    other.window_container.y = 200;
    const workspace = {acceptDrop: () => false};
    preview._workspace = workspace;
    other._workspace = workspace;
    const stage = new Actor();
    stage.children = [preview, other];
    preview.parent = stage;
    other.parent = stage;
    const gesture = {
        constructor: {$gtype: {name: 'FakeGesture'}}, state: 0, listeners: new Map(),
        connect(name, callback) { this.listeners.set(1, [name, callback]); return 1; },
        disconnect(id) { this.listeners.delete(id); },
        to(state) {
            this.state = state;
            for (const [name, callback] of this.listeners.values())
                name === 'notify::state' && callback();
        },
    };
    preview.actions = [gesture];
    // Input waits here until the stage paints, as GNOME queues it.
    const queue = [];
    let captured = null;
    let unprocessed = 0;
    const deliver = (type, coords) => {
        unprocessed++;
        queue.push(() => {
            unprocessed--;
            captured?.(stage, {type: () => type, get_coords: () => coords});
        });
    };
    const backlog = [];
    const windows = [];
    const listeners = new Map();

    let at = [0, 0];
    let pressedAt = null;
    let stale = false;
    let missed = 0;
    const onPreview = ([x, y]) => x >= 100 && x <= 500 && y >= 200 && y <= 500;
    let begun = 0;
    const device = {
        notify_absolute_motion(_time, x, y) {
            if (pressedAt)
                backlog.push(unprocessed);
            deliver(3, [x, y]);
            at = [x, y];
            stale = false;
            if (!drags || !pressedAt || !onPreview(pressedAt) || preview.inDrag || Math.hypot(x - pressedAt[0], y - pressedAt[1]) < 8)
                return;
            gesture.to(3);
            preview.inDrag = true;
            preview.opacity = 100;
            listeners.get('window-drag-begin')?.();
            // Not sampled the second time: what it eased has finished.
            if (++begun > 1) {
                preview.scale_x = preview.scale_y = 0.5;
                dash.opacity = 128;
            } else {
                if (scales)
                    preview.ease({scale_x: 0.5, scale_y: 0.5, duration: 250, mode: 3});
                dash.ease({opacity: 128, duration: 125, mode: 3});
            }
        },
        notify_button(_time, _button, state) {
            buttons.push(state);
            if (state === 1 && (stale || missed++ < misses))
                at = [at[0], 0];
            deliver(state === 1 ? 1 : 2, at);
            if (state === 1) {
                gesture.to(1);
                pressedAt = at;
                if (!drags)
                    strip.ease({opacity: 200, duration: 100, mode: 3});
                return;
            }
            pressedAt = null;
            if (!preview.inDrag)
                return;
            const [ox, oy] = other.window_container.get_transformed_position();
            const [ow, oh] = other.window_container.get_transformed_size();
            if (reverts && at[0] >= ox && at[0] <= ox + ow && at[1] >= oy && at[1] <= oy + oh &&
                workspace.acceptDrop()) {
                // Set back at once, then its opacity eases in; drag-end and the
                // dash's return follow that.
                preview.opacity = 0;
                preview.ease({opacity: 255, duration: 750, mode: 3, onStopped: () => {
                    preview.inDrag = false;
                    listeners.get('window-drag-end')?.();
                    dash.ease({opacity: 255, duration: 125, mode: 2});
                }});
                return;
            }
            listeners.get('window-drag-cancelled')?.();
            dash.ease({opacity: 255, duration: 125, mode: 2});
            preview.ease({x: 100, scale_x: 1, scale_y: 1, opacity: 255, duration: 250, mode: 3,
                onStopped: () => (preview.inDrag = false)});
        },
    };
    stage.context = {get_backend: () => ({get_default_seat: () => ({create_virtual_device: () => device})})};
    Object.assign(stage, {
        connect: (name, callback) => {
            if (name === 'captured-event') {
                captured = callback;
                return 'captured';
            }
            return setImmediate(() => {
                queue.splice(0).forEach(process => process());
                callback();
            });
        },
        disconnect: id => id === 'captured' && (captured = null),
        queue_redraw() {},
        get_actor_at_pos: () => preview.window_container,
    });

    const controls = {_stateAdjustment: {value: 1}, _thumbnailsBox: strip, dash};
    const fakes = {
        Clutter: {
            Actor, AnimationMode: {EASE_IN_QUAD: 2, EASE_OUT_QUAD: 3}, InputDeviceType: {POINTER_DEVICE: 0},
            PickMode: {REACTIVE: 1},
            BUTTON_PRIMARY: 1, ButtonState: {RELEASED: 0, PRESSED: 1},
            EventType: {BUTTON_PRESS: 1, BUTTON_RELEASE: 2, MOTION: 3}, EVENT_PROPAGATE: false,
        },
        St: {Adjustment: class { ease() {} }, Settings: {get: () => ({drag_threshold: 8})}},
        Gio: {
            _promisify() {},
            FileCreateFlags: {NONE: 0},
            File: {new_for_path: path => ({replace: () => ({path, close() {}})})},
            SubprocessFlags: {NONE: 0},
            SubprocessLauncher: class {
                setenv() {}
                spawnv() {
                    let workspace = 0;
                    const window = {
                        get_title: () => 'Lifecycle normal',
                        get_workspace: () => ({index: () => workspace}),
                        change_workspace_by_index: index => (workspace = index),
                    };
                    windows.push(window);
                    if (preview.metaWindow)
                        other.metaWindow ??= window;
                    else
                        preview.metaWindow = window;
                    return {get_if_exited: () => true};
                }
            },
            Settings: class { set_boolean() {} },
        },
        GLib: {
            getenv: name => name === 'GREF_OUT' ? out : null,
            get_tmp_dir: () => out,
            get_monotonic_time: () => 0,
            file_set_contents: (path, text) => {
                writeFileSync(path, text);
                if (path === `${out}/overview-drag.json`)
                    saved = JSON.parse(text);
            },
        },
        Shell: {Screenshot: class {
            async screenshot(_cursor, stream) { writeFileSync(stream.path, 'fake frame'); }
        }},
        Config: {PACKAGE_VERSION: 'fake, not GNOME output'},
        Main: {overview: {
            visible: false, animationInProgress: false, _overview: {controls},
            connect: (name, callback) => listeners.set(name, callback) && name,
            disconnect: name => listeners.delete(name),
            hide() { this.visible = false; },
            show() { this.visible = true; },
        }},
        Scripting: {disableHelperAutoExit: async () => {}, sleep: async ms => { stale ||= drifts && ms >= 1000; }},
        global: {
            stage,
            get_current_time: () => 0,
            get_pointer: () => [...at, 0],
            get_window_actors: () => windows.map(w => ({meta_window: w})),
            workspace_manager: {
                n_workspaces: 3,
                get_active_workspace_index: () => 0,
                get_workspace_by_index: () => ({activate() {}}),
            },
        },
        print: line => stdout.push(line),
        printerr: line => stderr.push(line),
    };
    const script = new Function(...Object.keys(fakes),
        `"use strict";\n${source}\nreturn {run};`)(...Object.values(fakes));
    const watching = () => Boolean(captured) || gesture.listeners.size > 0 || listeners.size > 0;
    return {script, stdout, stderr, buttons, backlog, watching, workspace, original: workspace.acceptDrop,
        saved: () => saved};
}

// A drag that never starts fails, says where, and lets the button go.
const still = load({drags: false});
await assert.rejects(still.script.run(), /drag-begin: the preview to be dragged/);
assert.equal(still.saved().stage, 'drag-begin');
assert.match(still.saved().error, /to be dragged/);
// It also says why, in the record and on stderr.
const why = {
    in_drag: false,
    window_drag_begin: false,
    pointer: [360, 410],
    under_press: {type: 'FakeActor', in_preview: true},
    preview: {position: [100, 200], size: [400, 300]},
    eases: [{type: 'FakeActor', on_preview: false, properties: ['opacity']}],
    press: [300, 350],
    drag_threshold: 8,
    // Each step as GNOME's seat reports it: [x, y, modifiers].
    steps: [['aim', 300, 350], ['press', 300, 350],
        ...[1, 2, 3, 4, 5, 6].map(i => ['motion', 300 + 10 * i, 350 + 10 * i])]
        .map(([sent, x, y]) => ({sent, pointer: [x, y, 0]})),
    events: [['motion', 301, 351], ['motion', 300, 350], ['button-press', 300, 350],
        ...[1, 2, 3, 4, 5, 6].map(i => ['motion', 300 + 10 * i, 350 + 10 * i])]
        .map(([type, x, y]) => ({type, at: [x, y]})),
    gesture_states: [{actor: 'Fake_WindowPreview', gesture: 'FakeGesture', state: 1}],
};
assert.deepEqual(still.saved().diagnostics, why);
assert(still.stderr.includes(`GREF overview drag diagnostics ${JSON.stringify(why)}`));
assert.deepEqual(still.buttons, [1, 0]);
assert(!still.stdout.includes('GREF overview drag done'));

// A drag that eases nothing on the preview is still sampled as GNOME ran it.
const unscaled = load({scales: false});
await unscaled.script.run();
assert.deepEqual(unscaled.saved().directions[0].transitions.map(t => `${t.part} ${t.property}`),
    ['dash opacity']);
assert.equal(unscaled.saved().directions[0].in_drag, true);
assert(!('diagnostics' in unscaled.saved()));

// A drop nothing takes is not a revert: it fails, says where, and restores all.
const refused = load({reverts: false});
await assert.rejects(refused.script.run(), /drag-revert: the drop to be accepted/);
assert.equal(refused.saved().stage, 'drag-revert');
assert.equal(refused.workspace.acceptDrop, refused.original);
assert(!refused.watching());
assert.deepEqual(refused.buttons, [1, 0, 1, 0]);

// A press stamped with a stale pointer position starts no drag: the script
// moves to the preview right before pressing, so that it lands on it.
const drifting = load({drifts: true});
await drifting.script.run();
assert.equal(drifting.stdout.at(-1), 'GREF overview drag done');
assert.deepEqual(drifting.buttons, [1, 0, 1, 0]);
assert.equal(drifting.saved().directions[0].in_drag, true);

// A press that lands elsewhere is released and made again, within reason.
const missing = load({misses: 2});
await missing.script.run();
assert.deepEqual(missing.buttons, [1, 0, 1, 0, 1, 0, 1, 0]);
assert.equal(missing.saved().directions[0].in_drag, true);
const lost = load({misses: 3});
await assert.rejects(lost.script.run(), /the press missed the preview \(pointer 300,0, wanted 300,350\)/);
assert.equal(lost.saved().stage, 'drag-begin');
assert.deepEqual(lost.buttons, [1, 0, 1, 0, 1, 0]);
assert.equal(lost.saved().diagnostics.steps.filter(s => s.sent === 'press').length, 3);
assert(!lost.watching());

const fake = load();
await fake.script.run();
assert.equal(fake.stdout.at(-1), 'GREF overview drag done');
assert.deepEqual(fake.buttons, [1, 0, 1, 0]);
// GNOME has processed each input step before the next one is sent.
assert.deepEqual(fake.backlog.slice(0, 6), [0, 0, 0, 0, 0, 0]);
assert(!fake.watching());
assert(!still.watching());
const [begin, cancel, revert] = fake.saved().directions;
assert.deepEqual([begin.name, begin.in_drag, begin.cancelled], ['drag-begin', true, false]);
assert.deepEqual([cancel.name, cancel.cancelled], ['drag-cancel', true]);
const held = d => d.transitions.map(t => `${t.part} ${t.property} ${t.duration_ms} ${t.mode}`).sort();
assert.deepEqual(held(begin), ['dash opacity 125 EASE_OUT_QUAD',
    'drag_actor scale-x 250 EASE_OUT_QUAD', 'drag_actor scale-y 250 EASE_OUT_QUAD']);
assert(held(cancel).includes('dash opacity 125 EASE_IN_QUAD'));
assert(held(cancel).includes('drag_actor opacity 250 EASE_OUT_QUAD'));
assert.deepEqual(begin.samples.map(s => s.t_ms), TIMES);
assert.deepEqual(begin.samples.map(s => s.dash.opacity),
    TIMES.map(t => 255 - 127 * Math.min(t, 125) / 125));
assert.deepEqual(begin.samples.map(s => s.drag_actor.rect[2]),
    TIMES.map(t => 400 * (1 - 0.5 * Math.min(t, 250) / 250)));
assert.equal(cancel.samples.at(-1).drag_actor.opacity, 255);
assert.equal(cancel.settled.dash.opacity, 255);
assert.deepEqual(Object.keys(begin.settled), ['png', 'drag_actor', 'source_preview', 'dash', 'strip']);

// An accepted drop is put back at once and its opacity eases in over 750 ms,
// the dash fading back only once that is done: sampled, not left to release.
assert.deepEqual([revert.name, revert.accepted, revert.reverted, revert.cancelled],
    ['drag-revert', true, true, false]);
assert.deepEqual(held(revert), ['dash opacity 125 EASE_IN_QUAD', 'drag_actor opacity 750 EASE_OUT_QUAD']);
assert.deepEqual(revert.transitions.map(t => `${t.property} ${t.since_ms}`).sort(),
    ['opacity 0', 'opacity 750']);
assert.deepEqual(revert.samples.map(s => s.t_ms), REVERT_TIMES);
assert.deepEqual(revert.samples.map(s => s.drag_actor.opacity),
    REVERT_TIMES.map(t => 255 * Math.min(t, 750) / 750));
assert.deepEqual(revert.samples.map(s => s.dash.opacity),
    REVERT_TIMES.map(t => 128 + 127 * Math.min(Math.max(t - 750, 0), 125) / 125));
assert.equal(revert.settled.drag_actor.opacity, 255);
assert.equal(revert.settled.dash.opacity, 255);
// The workspace is left as it was, whatever happened.
assert.equal(fake.workspace.acceptDrop, fake.original);
