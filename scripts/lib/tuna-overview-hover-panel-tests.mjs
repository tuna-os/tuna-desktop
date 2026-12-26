// tests/gnome-reference/overview-hover-panel.js against a fake GNOME whose
// transitions move only when seeked, or when the script sleeps without holding
// them. Its durations and sizes are made up: NOT GNOME output.
// Usage: node tuna-overview-hover-panel-tests.mjs SCRIPT OUT_DIR
import assert from 'node:assert/strict';
import {readFileSync, writeFileSync} from 'node:fs';

const source = readFileSync(process.argv[2], 'utf8')
    .replace(/^import .*;$/gm, '').replace(/^export /gm, '');
const out = process.argv[3];

// `hovers` false: the preview never reacts to the pointer. `enabled` false: its
// overlay is disabled. `methods` false: it has no showOverlay or hideOverlay.
function load({hovers = true, enabled = true, methods = true} = {}) {
    const stdout = [];
    const animated = [];
    let saved = null;
    let hovered = false;
    let leaving = false;
    const motions = [];
    class Transition {
        constructor(target, name, to, {duration, mode, onComplete}) {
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
            assert.equal(this.elapsed, this.duration, `${this.name} released before its end`);
            this.finish();
        }
        finish() {
            this.target[this.key] = this.to;
            this.target.transitions.delete(this.name);
            this.onComplete?.();
        }
    }
    class Actor {
        static $gtype = {name: 'FakeActor'};
        transitions = new Map();
        constructor(props = {}) {
            Object.assign(this, {visible: true, opacity: 255, scale_x: 1, scale_y: 1,
                rect: [400, 200, 400, 300], children: [], ...props});
            animated.push(this);
        }
        get_children() { return this.children; }
        get_paint_opacity() { return this.opacity; }
        get_transformed_position() { return this.rect.slice(0, 2); }
        get_transformed_size() { return [this.rect[2] * this.scale_x, this.rect[3] * this.scale_y]; }
        contains(actor) { return this.children.includes(actor); }
        get_transition(name) { return this.transitions.get(name) ?? null; }
        ease({duration, mode, onComplete, ...values}) {
            Object.entries(values).forEach(([key, to], i) => {
                const name = key.replaceAll('_', '-');
                this.transitions.set(name, new Transition(this, name, to,
                    {duration, mode, onComplete: i === 0 ? onComplete : undefined}));
            });
        }
        ease_property() {}
    }
    class Preview extends Actor {
        static $gtype = {name: 'Fake_WindowPreview'};
    }
    // The open test window's preview; each createTestWindow makes a new one.
    let preview, windowContainer, title, close;
    const windows = [];
    const created = [];
    const destroyed = [];
    const openPreview = rect => {
        windowContainer = new Actor({rect});
        title = new Actor({visible: false});
        close = new Actor({visible: false});
        preview = new Preview({window_container: windowContainer, _title: title, _closeButton: close,
            children: [windowContainer, title, close]});
        Object.assign(preview, {overlayEnabled: enabled, _overlayShown: false});
        if (methods) {
            preview.showOverlay = animate => (assert(animate), overlay(true));
            preview.hideOverlay = animate => (assert(animate), overlay(false));
        }
    };
    const overlay = on => {
        if (!preview.overlayEnabled || preview._overlayShown === on)
            return;
        preview._overlayShown = on;
        for (const actor of [title, close]) {
            actor.opacity = on ? 0 : 255;
            actor.visible = true;
            actor.ease({opacity: on ? 255 : 0, duration: 200, mode: 3,
                onComplete: () => (actor.visible = on)});
        }
        windowContainer.ease({scale_x: on ? 1.1 : 1, scale_y: on ? 1.1 : 1, duration: 200, mode: 3});
    };
    let at = [0, 0];
    const inPreview = ([x, y]) => {
        if (!windows.length)
            return false;
        const [left, top, width, height] = windowContainer.rect;
        return x >= left && x < left + width && y >= top && y < top + height;
    };
    const pointer = {
        notify_absolute_motion(_time, x, y) {
            at = [x, y];
            motions.push(at);
            const inside = inPreview(at);
            if (!hovers)
                return;
            if (inside && !hovered) {
                hovered = true;
                overlay(true);
            }
            leaving = hovered && !inside;
        },
    };
    const fakes = {
        Clutter: {Actor, AnimationMode: {EASE_OUT_QUAD: 3},
            InputDeviceType: {POINTER_DEVICE: 0}, PickMode: {REACTIVE: 1}},
        St: {Adjustment: class { ease() {} }, Settings: {get: () => ({enable_animations: true})}},
        Gio: {
            _promisify() {},
            FileCreateFlags: {NONE: 0},
            File: {new_for_path: path => ({replace: () => ({path, close() {}})})},
        },
        GLib: {
            getenv: name => name === 'GREF_OUT' ? out : null,
            get_monotonic_time: () => 0,
            file_set_contents: (path, text) => {
                assert.equal(path, `${out}/overview-hover-panel.json`);
                writeFileSync(path, text);
                saved = JSON.parse(text);
            },
        },
        Shell: {Screenshot: class {
            async screenshot(_cursor, stream) { writeFileSync(stream.path, 'fake frame'); }
        }},
        Config: {PACKAGE_VERSION: 'fake, not GNOME output'},
        Main: {
            overview: {
                visible: true, animationInProgress: false,
                _overview: {controls: {_stateAdjustment: {value: 1}}},
                hide() { this.visible = false; },
                show() { this.visible = true; },
            },
        },
        Scripting: {
            disableHelperAutoExit: async () => {},
            createTestWindow: async ({width, height}) => {
                assert.equal(windows.length, 0, 'more than one test window');
                windows.push({});
                created.push([width, height]);
                openPreview(width === height ? [450, 150, 300, 300]
                    : width > height ? [400, 200, 400, 300] : [500, 100, 180, 280]);
            },
            waitTestWindows: async () => {},
            destroyTestWindows: async () => {
                destroyed.push({overview: fakes.Main.overview.visible, pointer: at,
                    overlay: [title.visible, close.visible]});
                windows.length = 0;
            },
            // GNOME hides the overlay only after an idle timeout.
            sleep: async () => {
                if (leaving) {
                    leaving = hovered = false;
                    overlay(false);
                }
                for (const actor of animated) {
                    for (const transition of [...actor.transitions.values()].filter(t => !t.paused))
                        transition.finish();
                }
            },
        },
        global: {
            get_pointer: () => [...at, 0],
            get_window_actors: () => [...windows],
            stage: {
                get_actor_at_pos: () => inPreview(at) ? windowContainer : null,
                constructor: {$gtype: {name: 'FakeStage'}},
                get_children: () => windows.length ? [preview] : [],
                connect: (_name, callback) => setImmediate(callback),
                disconnect() {},
                queue_redraw() {},
                context: {get_backend: () => ({get_default_seat: () => ({
                    create_virtual_device: () => pointer,
                })})},
            },
        },
        print: line => stdout.push(line),
        printerr() {},
    };
    const script = new Function(...Object.keys(fakes),
        `"use strict";\n${source}\nreturn {run};`)(...Object.values(fakes));
    return {script, stdout, motions, created, destroyed, saved: () => saved};
}

// Neither the pointer nor the preview's own method starts a transition.
for (const [options, message] of [
    [{hovers: false, enabled: false}, /timed out waiting for hover-enter: a transition/],
    [{hovers: false, methods: false}, /hover-enter: the preview has no showOverlay method/],
]) {
    const broken = load(options);
    await assert.rejects(broken.script.run(), message);
    const {stage, error, directions: [direction]} = broken.saved();
    assert.equal(stage, 'hover-enter');
    assert.equal(direction.input, 'signal');
    assert.deepEqual(direction.diagnostics, {
        pointer: [600, 350], picked: 'FakeActor', picked_in_preview: true,
        overlay_enabled: options.enabled ?? true, overlay_shown: false,
        title: {visible: false, opacity: 255}, close_button: {visible: false, opacity: 255},
        animations_enabled: true,
    });
    assert(error.includes(JSON.stringify(direction.diagnostics)), error);
    assert(!broken.stdout.includes('GREF overview hover panel done'));
}

const fake = load();
await fake.script.run();
assert.equal(fake.stdout.at(-1), 'GREF overview hover panel done');
const directions = fake.saved().directions;
assert.deepEqual(directions.map(d => d.name),
    ['hover-enter', 'hover-leave', 'hover-enter-portrait', 'hover-leave-portrait',
        'hover-enter-square', 'hover-leave-square']);
const [enter, leave, portraitEnter, portraitLeave, squareEnter, squareLeave] = directions;
// One window at a time, replaced with the overview closed and nothing hovered.
assert.deepEqual(fake.created, [[640, 480], [360, 560], [480, 480]]);
const resting = {overview: false, pointer: [20, 700], overlay: [false, false]};
assert.deepEqual(fake.destroyed, [resting, resting]);
assert.deepEqual(directions.map(d => d.preview_size),
    [[400, 300], [400, 300], [180, 280], [180, 280], [300, 300], [300, 300]]);
assert.deepEqual(portraitEnter.samples[0].window.rect, [500, 100, 180, 280]);
assert.deepEqual([portraitEnter.settled.title.visible, portraitLeave.settled.title.visible], [true, false]);
assert.deepEqual(squareEnter.samples[0].window.rect, [450, 150, 300, 300]);
assert.deepEqual([squareEnter.settled.title.visible, squareLeave.settled.title.visible], [true, false]);
assert.equal(new Set(directions.flatMap(d => [...d.samples, d.settled].map(s => s.png))).size, 42);
const transition = (part, property) => (
    {part, target: 'FakeActor', property, duration_ms: 200, mode: 'EASE_OUT_QUAD', delay_ms: 0, since_ms: 0});
assert.deepEqual(enter.transitions, [transition('title', 'opacity'), transition('close_button', 'opacity'),
    transition('window', 'scale-x'), transition('window', 'scale-y')]);
assert.deepEqual(enter.samples.map(s => s.t_ms), [0, 50, 100, 150, 200, 250]);
assert.deepEqual(enter.samples.map(s => s.title.opacity), [0, 63.75, 127.5, 191.25, 255, 255]);
assert.deepEqual(leave.samples.map(s => s.close_button.opacity), [255, 191.25, 127.5, 63.75, 0, 0]);
assert.deepEqual(enter.samples[0].window,
    {visible: true, opacity: 255, paint_opacity: 255, scale: [1, 1], rect: [400, 200, 400, 300]});
assert.deepEqual([enter.settled.title.visible, leave.settled.title.visible], [true, false]);
// Each move is a 1 px nudge and then the target.
assert.deepEqual(fake.motions,
    [[21, 701], [20, 700], [601, 351], [600, 350], [21, 701], [20, 700],
        [21, 701], [20, 700], [591, 241], [590, 240], [21, 701], [20, 700],
        [21, 701], [20, 700], [601, 301], [600, 300], [21, 701], [20, 700]]);
assert.deepEqual(directions.map(d => d.input), Array(6).fill('pointer'));

// A preview that ignores the pointer is hovered by its own methods.
const ignored = load({hovers: false});
await ignored.script.run();
assert.equal(ignored.stdout.at(-1), 'GREF overview hover panel done');
const signalled = ignored.saved().directions;
assert.deepEqual(signalled.map(d => d.input), Array(6).fill('signal'));
assert.deepEqual(signalled.map(d => d.transitions), directions.map(d => d.transitions));
assert.deepEqual(signalled.map(d => d.samples), directions.map(d => d.samples));
