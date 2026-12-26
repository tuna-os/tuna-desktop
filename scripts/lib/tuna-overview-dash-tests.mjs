// tests/gnome-reference/overview-dash.js run against a fake GNOME with a made-up
// dash: NOT GNOME output. Its transitions move only when seeked or released.
// Usage: node tuna-overview-dash-tests.mjs SCRIPT OUT
import assert from 'node:assert/strict';
import {mkdirSync, writeFileSync} from 'node:fs';
import {readFileSync} from 'node:fs';

const source = readFileSync(process.argv[2], 'utf8')
    .replace(/^import .*;$/gm, '').replace(/^export /gm, '');
// The directory of the good run's capture, which the distiller reads afterwards.
const capture = process.argv[3];

// `animates` false: the dash shows an added item without a transition.
// `pointerHovers` false: pointer motion changes no hover state, as in the headless
// capture. `signalHovers` false: set_hover() starts nothing either.
function load({animates = true, pointerHovers = true, signalHovers = true, out = capture} = {}) {
    mkdirSync(out, {recursive: true});
    const stdout = [];
    const stderr = [];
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
        children = [];
        visible = true;
        opacity = 255;
        x = 0;
        y = 700;
        scale_x = 1;
        scale_y = 1;
        width = 80;
        get_children() { return this.children; }
        get_transition(name) { return this.transitions.get(name) ?? null; }
        get_paint_opacity() { return this.opacity; }
        get_transformed_position() { return [this.position?.() ?? this.x, this.y]; }
        get_transformed_size() { return [this.width * this.scale_x, 80 * this.scale_y]; }
        ease({duration, mode, onComplete, ...props}) {
            const names = Object.keys(props);
            for (const name of names) {
                const property = name.replaceAll('_', '-');
                this.transitions.set(property, new Transition(this, property, props[name],
                    duration, mode, name === names[0] ? onComplete : null));
            }
        }
        ease_property() {}
    }

    const box = new Actor();
    const showApps = new Actor();
    // The box lays its items out side by side; an item takes its scaled width.
    const place = item => {
        item.position = () => 100 + box.children.slice(0, box.children.indexOf(item))
            .reduce((sum, child) => sum + child.width * child.scale_x, 0);
    };
    showApps.position = () => 100 + box.children.reduce((sum, c) => sum + c.width * c.scale_x, 0);
    const label = new Actor();
    label.visible = false;
    function item(id) {
        const actor = new Actor();
        const icon = new Actor();
        icon.app = {get_id: () => id};
        icon._delegate = icon;
        icon.hover = false;
        icon.track_hover = true;
        icon.shouldShowTooltip = () => true;
        icon.set_hover = value => {
            if (signalHovers)
                setHover(icon, value);
        };
        actor.child = icon;
        actor.label = label;
        place(actor);
        return actor;
    }
    box.children = [item('one.desktop'), item('two.desktop')];
    const dash = {_box: box, _showAppsIcon: showApps, iconSize: 64};

    let added = null;
    const appStarted = () => {
        added = item('window:1');
        added.scale_x = added.scale_y = added.opacity = 0;
        box.children.push(added);
        if (animates)
            added.ease({scale_x: 1, scale_y: 1, opacity: 255, duration: 200, mode: 3});
    };
    const appQuit = () => added.ease({scale_x: 0, scale_y: 0, opacity: 0, duration: 200, mode: 3,
        onComplete: () => box.children.splice(box.children.indexOf(added), 1)});

    // Dash._syncLabel on notify::hover.
    function setHover(icon, value) {
        if (icon.hover === value)
            return;
        icon.hover = value;
        if (value) {
            label.opacity = 0;
            label.visible = true;
            label.ease({opacity: 255, duration: 150, mode: 3});
        } else {
            label.ease({opacity: 0, duration: 100, mode: 3, onComplete: () => (label.visible = false)});
        }
    }
    const motions = [];
    let pointer = [0, 0];
    const device = {
        notify_absolute_motion(_time, x, y) {
            motions.push([x, y]);
            pointer = [x, y];
            if (!pointerHovers)
                return;
            const first = box.children[0];
            const [left, top] = first.get_transformed_position();
            const [width, height] = first.get_transformed_size();
            setHover(first.child, x >= left && x < left + width && y >= top && y < top + height);
        },
    };
    const stage = new Actor();
    stage.context = {get_backend: () => ({get_default_seat: () => ({create_virtual_device: () => device})})};
    Object.assign(stage, {
        connect: (_name, callback) => setImmediate(callback),
        disconnect() {},
        queue_redraw() {},
        get_actor_at_pos: () => stage,
    });

    const windows = [];
    let command = null;
    let favorites = null;
    const fakes = {
        Clutter: {
            Actor, AnimationMode: {EASE_OUT_QUAD: 3}, InputDeviceType: {POINTER_DEVICE: 0},
            PickMode: {REACTIVE: 1},
        },
        St: {
            Adjustment: class { ease() {} },
            Settings: {get: () => ({enable_animations: true})},
        },
        Gio: {
            _promisify() {},
            FileCreateFlags: {NONE: 0},
            File: {new_for_path: path => ({replace: () => ({path, close() {}})})},
            SubprocessFlags: {NONE: 0},
            SubprocessLauncher: class {
                setenv(name, value) {
                    if (name === 'TUNA_LIFECYCLE_COMMAND')
                        command = value;
                }
                spawnv() {
                    windows.push({get_title: () => 'Lifecycle normal'});
                    appStarted();
                    return {get_if_exited: () => true};
                }
            },
            Settings: class {
                set_strv(_key, value) { favorites = value; }
            },
        },
        GLib: {
            getenv: name => name === 'GREF_OUT' ? out : null,
            get_tmp_dir: () => out,
            get_monotonic_time: () => 0,
            file_set_contents: (path, text) => {
                writeFileSync(path, text);
                if (path === `${out}/overview-dash.json`)
                    saved = JSON.parse(text);
                else if (path === command && JSON.parse(text).action === 'close')
                    appQuit();
            },
        },
        Shell: {Screenshot: class {
            async screenshot(_cursor, {path}) { writeFileSync(path, 'fake'); }
        }},
        Config: {PACKAGE_VERSION: 'fake, not GNOME output'},
        Main: {overview: {
            visible: true, animationInProgress: false,
            hide() {}, show() {},
            _overview: {controls: {_stateAdjustment: {value: 1}, dash}},
        }},
        Scripting: {sleep: async () => {}, disableHelperAutoExit: async () => {}},
        global: {
            stage,
            get_pointer: () => [...pointer, 0],
            get_window_actors: () => windows.map(w => ({meta_window: w})),
        },
        print: line => stdout.push(line),
        printerr: line => stderr.push(line),
    };
    const script = new Function(...Object.keys(fakes),
        `"use strict";\n${source}\nreturn {run};`)(...Object.values(fakes));
    return {script, stdout, stderr, favorites: () => favorites, saved: () => saved, motions};
}

// A missing transition fails loudly and says where.
const still = load({animates: false, out: `${capture}/still`});
await assert.rejects(still.script.run(), /dash-add: GNOME ran no scale-x transition of item/);
assert.equal(still.saved().stage, 'dash-add');
assert(!still.stdout.includes('GREF overview dash done'));

const fake = load();
await fake.script.run();
assert.equal(fake.stdout.at(-1), 'GREF overview dash done');
assert.equal(fake.favorites().length, 3);
const [add, remove, show, hide] = fake.saved().directions;
assert.deepEqual(fake.saved().directions.map(d => d.name),
    ['dash-add', 'dash-remove', 'label-show', 'label-hide']);
const held = d => d.transitions.map(t => `${t.part} ${t.property} ${t.duration_ms} ${t.mode}`).sort();
assert.deepEqual(held(add), ['item opacity 200 EASE_OUT_QUAD', 'item scale-x 200 EASE_OUT_QUAD',
    'item scale-y 200 EASE_OUT_QUAD']);
assert.deepEqual(held(show), ['label opacity 150 EASE_OUT_QUAD']);
assert.deepEqual(held(hide), ['label opacity 100 EASE_OUT_QUAD']);
assert.deepEqual(add.samples.map(s => s.t_ms), [0, 50, 100, 125, 150, 200]);
assert.deepEqual(show.samples.map(s => s.t_ms), [0, 25, 50, 75, 100, 125, 150]);
assert.deepEqual(hide.samples.map(s => s.t_ms), [0, 25, 50, 75, 100]);
assert.deepEqual(add.samples.map(s => s.item.scale_x), [0, 0.25, 0.5, 0.625, 0.75, 1]);
assert.deepEqual(add.samples.map(s => s.neighbours['show-apps'][0]), [260, 280, 300, 310, 320, 340]);
assert.equal(add.settled.item.opacity, 255);
assert.equal(remove.samples.at(-1).item.opacity, 0);
assert.equal(remove.settled.item, null);
assert.deepEqual(Object.keys(remove.settled.neighbours), ['one.desktop', 'two.desktop', 'show-apps']);
assert.equal(show.settled.label.opacity, 255);
assert.equal(hide.settled.label.visible, false);
// Each pointer move is a 1 px nudge, then the target.
for (let i = 0; i < fake.motions.length; i += 2) {
    const [[nx, ny], [x, y]] = fake.motions.slice(i, i + 2);
    assert.deepEqual([x - nx, y - ny], [1, 0]);
}
assert.deepEqual([show.input, hide.input], ['pointer', 'pointer']);

// Where pointer motion starts nothing, GNOME's own hover handling is driven.
const deaf = load({pointerHovers: false, out: `${capture}/deaf`});
await deaf.script.run();
const [, , deafShow, deafHide] = deaf.saved().directions;
assert.deepEqual([deafShow.input, deafHide.input], ['signal', 'signal']);
assert.deepEqual(held(deafShow), ['label opacity 150 EASE_OUT_QUAD']);
assert.deepEqual(held(deafHide), ['label opacity 100 EASE_OUT_QUAD']);
assert.equal(deafShow.settled.label.opacity, 255);
assert.equal(deafHide.settled.label.visible, false);

// Where that starts nothing too, the error and the JSON say why.
const dead = load({pointerHovers: false, signalHovers: false, out: `${capture}/dead`});
await assert.rejects(dead.script.run(), /timed out waiting for label-show: the label's fade; \{"pointer":/);
assert.equal(dead.saved().stage, 'label-show');
const failed = dead.saved().directions.at(-1);
assert.equal(failed.input, 'signal');
const {pointer, ...diagnostics} = failed.diagnostics;
assert.equal(pointer.length, 2);
assert.deepEqual(diagnostics, {picked: 'FakeActor', hover: false, track_hover: true,
    should_show_tooltip: true, label: {visible: false, opacity: 255}, animations_enabled: true});
assert(dead.saved().error.includes(JSON.stringify(failed.diagnostics)));
