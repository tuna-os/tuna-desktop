// tests/gnome-reference/overview-thumbnails.js run against a fake GNOME whose
// thumbnail steps follow one another as workspaceThumbnail.js's do: each is
// issued from a later once the one before it completes. Each step takes 200 ms,
// as SLIDE_ANIMATION_TIME and RESCALE_ANIMATION_TIME in 51.0.
// Usage: node tuna-overview-thumbnails-tests.mjs SCRIPT OUT
import assert from 'node:assert/strict';
import {readFileSync, writeFileSync} from 'node:fs';

const source = readFileSync(process.argv[2], 'utf8')
    .replace(/^import .*;$/gm, '').replace(/^export /gm, '');
const out = process.argv[3];
const DURATION = 200;
const TIMES = [0, 50, 100, 150, 200, 250, 300, 350, 400, 450];

// `animate: false`: GNOME changes the thumbnails without any transition.
// `stripStays`: the strip never hides, so the fixture check must fail.
function load({animate = true, stripStays = false} = {}) {
    const stdout = [];
    let saved = null;
    let laters = [];
    const running = new Set();
    const runLaters = () => {
        for (const later of laters.splice(0))
            later();
    };

    class Transition {
        constructor(target, name, to, onComplete) {
            Object.assign(this, {target, name, to, onComplete, from: target[name], elapsed: 0, paused: false});
            running.add(this);
        }
        pause() { this.paused = true; }
        get_duration() { return DURATION; }
        get_delay() { return 0; }
        get_progress_mode() { return 3; }
        advance(ms) {
            assert(this.paused && ms >= 0 && ms <= DURATION, `seeked to ${ms}`);
            this.elapsed = ms;
        }
        emit(signal, ms) {
            assert.deepEqual([signal, ms], ['new-frame', this.elapsed]);
            this.target[this.name] = this.from + (this.to - this.from) * ms / DURATION;
        }
        start() { this.paused = false; }
        finish() {
            running.delete(this);
            this.target[this.name] = this.to;
            this.target.transitions.delete(this.name);
            this.onComplete?.();
        }
    }
    class Actor {
        static $gtype = {name: 'FakeActor'};
        transitions = new Map();
        visible = true;
        opacity = 255;
        get_transition(name) { return this.transitions.get(name) ?? null; }
        connect() {}
        get_paint_opacity() { return this.opacity; }
        get_transformed_position() { return [1, 2]; }
        get_transformed_size() { return [3, 4]; }
        ease() {}
        ease_property(name, to, {onComplete} = {}) {
            if (animate) {
                this.transitions.set(name, new Transition(this, name, to, onComplete));
            } else {
                this[name] = to;
                onComplete?.();
            }
        }
    }
    class Widget extends Actor {
        has_style_class_name(name) { return name === 'workspace-background'; }
        get_children() { return []; }
    }
    class Preview extends Actor {
        static $gtype = {name: 'Fake_WindowPreview'};
        constructor(window, id) {
            super();
            this.metaWindow = {get_stable_sequence: () => id};
            this.window_container = new Actor();
        }
        get_children() { return []; }
    }
    class ThumbnailsBox extends Actor {
        static $gtype = {name: 'Fake_ThumbnailsBox'};
        'expand-fraction' = 1;
        get expandFraction() { return this['expand-fraction']; }
        show() { this.visible = true; }
    }
    class Thumbnail extends Actor {
        static $gtype = {name: 'Fake_WorkspaceThumbnail'};
        constructor(workspace, fresh) {
            super();
            this.workspace = workspace;
            this['collapse-fraction'] = this['slide-position'] = fresh ? 1 : 0;
        }
        get collapse_fraction() { return this['collapse-fraction']; }
        get slide_position() { return this['slide-position']; }
    }

    let nextWorkspace = 0;
    const workspaces = [{id: nextWorkspace++}];
    const windows = [];
    const box = new ThumbnailsBox();
    box._thumbnails = [new Thumbnail(workspaces[0], false)];
    let overview = false;
    let shouldShow = false;

    // overviewControls.js: the strip shows for more than two workspaces.
    function updateShouldShow() {
        const show = stripStays || workspaces.length > 2;
        if (show === shouldShow)
            return;
        shouldShow = show;
        if (!overview)
            return;
        box.show();
        box.ease_property('expand-fraction', show ? 1 : 0, {onComplete: () => (box.visible = show)});
    }
    // GNOME creates the thumbnails as the overview shows, and destroys them as it hides.
    function createThumbnails() {
        box._thumbnails = workspaces.map(ws => new Thumbnail(ws, false));
        box.visible = shouldShow;
        box['expand-fraction'] = shouldShow ? 1 : 0;
    }
    const workspaceViews = () => workspaces.map(ws => Object.assign(new Actor(), {
        get_children: () => [new Widget(), ...windows.filter(w => w.workspace === ws)
            .map(w => new Preview(w, windows.indexOf(w)))],
    }));

    // GNOME keeps one empty workspace at the end and removes the other empty ones.
    function checkWorkspaces() {
        const used = ws => windows.some(w => w.workspace === ws);
        for (const ws of workspaces.slice(0, -1).filter(ws => !used(ws) && ws !== workspaces[0])) {
            workspaces.splice(workspaces.indexOf(ws), 1);
            const thumbnail = box._thumbnails.find(t => t.workspace === ws);
            if (!overview) {
                box._thumbnails.splice(box._thumbnails.indexOf(thumbnail), 1);
                continue;
            }
            // workspaceThumbnail.js:_updateStates waits while the strip hides.
            if (!stripStays && workspaces.length <= 2)
                continue;
            laters.push(() => thumbnail.ease_property('slide-position', 1, {onComplete: () => laters.push(
                () => thumbnail.ease_property('collapse-fraction', 1, {onComplete: () =>
                    box._thumbnails.splice(box._thumbnails.indexOf(thumbnail), 1)}))}));
        }
        if (used(workspaces.at(-1))) {
            const ws = {id: nextWorkspace++};
            workspaces.push(ws);
            const fresh = overview && shouldShow;
            const thumbnail = new Thumbnail(ws, fresh);
            box._thumbnails.push(thumbnail);
            if (fresh) {
                laters.push(() => thumbnail.ease_property('collapse-fraction', 0, {onComplete: () => laters.push(
                    () => thumbnail.ease_property('slide-position', 0))}));
            }
        }
        updateShouldShow();
    }
    function addWindow() {
        const window = {
            workspace: workspaces[0],
            get_title: () => 'Lifecycle normal',
            get_workspace: () => ({index: () => workspaces.indexOf(window.workspace)}),
            change_workspace_by_index(index) {
                window.workspace = workspaces[index];
                checkWorkspaces();
            },
        };
        windows.push(window);
        checkWorkspaces();
    }

    const controls = {
        _stateAdjustment: {value: 1}, _thumbnailsBox: box,
        _workspacesDisplay: {_workspacesViews: [{get _workspaces() { return workspaceViews(); }}]},
    };
    const fakes = {
        Clutter: {Actor, AnimationMode: {EASE_OUT_QUAD: 3}},
        St: {Adjustment: class { ease() {} }, Widget},
        Gio: {
            _promisify() {},
            FileCreateFlags: {NONE: 0},
            File: {new_for_path: path => ({replace: () => ({path, close() {}})})},
            SubprocessFlags: {NONE: 0},
            SubprocessLauncher: class {
                setenv() {}
                spawnv() {
                    addWindow();
                    return {get_if_exited: () => true};
                }
            },
            Settings: class {
                set_boolean() {}
                get_boolean() { return true; }
            },
        },
        GLib: {
            getenv: name => name === 'GREF_OUT' ? out : null,
            get_tmp_dir: () => out,
            file_set_contents: (path, text) => {
                writeFileSync(path, text);
                if (path === `${out}/overview-thumbnails.json`)
                    saved = JSON.parse(text);
            },
        },
        Shell: {Screenshot: class {
            async screenshot(_cursor, stream) { writeFileSync(stream.path, 'fake frame'); }
        }},
        Config: {PACKAGE_VERSION: 'fake, not GNOME output'},
        Main: {layoutManager: {primaryIndex: 0}, overview: {
            visible: false, animationInProgress: false, _overview: {controls},
            hide() { overview = this.visible = false; },
            show() {
                overview = this.visible = true;
                createThumbnails();
            },
        }},
        Scripting: {
            disableHelperAutoExit: async () => {},
            sleep: async () => {
                do {
                    runLaters();
                    for (const transition of [...running].filter(t => !t.paused))
                        transition.finish();
                } while (laters.length || [...running].some(t => !t.paused));
            },
        },
        global: {
            get_current_time: () => 0,
            get_window_actors: () => windows.map(w => ({meta_window: w})),
            workspace_manager: {
                get n_workspaces() { return workspaces.length; },
                get_active_workspace_index: () => 0,
                get_workspace_by_index: () => ({activate() {}}),
            },
            stage: {
                connect: (_name, callback) => setImmediate(() => {
                    for (const transition of [...running].filter(t => !t.paused))
                        transition.finish();
                    runLaters();
                    callback();
                }),
                disconnect() {},
                queue_redraw() {},
            },
        },
        print: line => stdout.push(line),
        printerr() {},
    };
    const script = new Function(...Object.keys(fakes),
        `"use strict";\n${source}\nreturn {run};`)(...Object.values(fakes));
    return {script, stdout, saved: () => saved};
}

// Without a thumbnail transition the capture fails, and says where.
const still = load({animate: false});
await assert.rejects(still.script.run(), /thumbnail-add: a thumbnail transition/);
assert.equal(still.saved().stage, 'thumbnail-add');
assert.match(still.saved().error, /thumbnail transition/);
assert(!still.stdout.includes('GREF overview thumbnails done'));

// A strip that is not hidden with two workspaces fails the fixture check.
const shown = load({stripStays: true});
await assert.rejects(shown.script.run(), /strip-appear: the strip is visible/);
assert.equal(shown.saved().stage, 'strip-appear');

const fake = load();
await fake.script.run();
assert.equal(fake.stdout.at(-1), 'GREF overview thumbnails done');
const [add, collapse, appear, disappear] = fake.saved().directions;
const steps = d => d.transitions.map(t => [t.property, t.since_ms, t.duration_ms, t.mode]);
// The second step is issued when the first ends, not at a sample time.
assert.deepEqual(steps(add),
    [['collapse-fraction', 0, DURATION, 'EASE_OUT_QUAD'], ['slide-position', DURATION, DURATION, 'EASE_OUT_QUAD']]);
assert.deepEqual(steps(collapse),
    [['slide-position', 0, DURATION, 'EASE_OUT_QUAD'], ['collapse-fraction', DURATION, DURATION, 'EASE_OUT_QUAD']]);
assert.deepEqual(add.samples.map(s => s.t_ms), TIMES);
const last = (d, field) => d.samples.map(s => s.thumbnails.at(-1)[field]);
const ramp = TIMES.map(t => Math.min(t, DURATION) / DURATION);
const later = TIMES.map(t => Math.min(Math.max(t - DURATION, 0), DURATION) / DURATION);
const close = (got, want) => got.forEach((v, i) => assert(Math.abs(v - want[i]) < 1e-9, `${got} != ${want}`));
close(last(add, 'collapse_fraction'), ramp.map(p => 1 - p));
close(last(add, 'slide_position'), later.map(p => 1 - p));
assert.equal(add.settled.thumbnails.length, 4);
// The emptied workspace is the second; its thumbnail goes once collapsed.
assert.deepEqual(collapse.samples.map(s => s.thumbnails.length), [4, 4, 4, 4, 4, 4, 4, 4, 3, 3]);
close(collapse.samples.slice(0, 8).map(s => s.thumbnails[1].slide_position), ramp.slice(0, 8));
close(collapse.samples.slice(0, 8).map(s => s.thumbnails[1].collapse_fraction), later.slice(0, 8));
assert.equal(collapse.settled.thumbnails.length, 3);
// The last sample shows each chain finished.
assert.equal(add.samples.at(-1).thumbnails.at(-1).slide_position, 0);
assert.equal(collapse.samples.at(-1).thumbnails.length, 3);
assert.deepEqual(add.samples[0].strip, {visible: true, opacity: 255, paint_opacity: 255, rect: [1, 2, 3, 4]});
// A thumbnail keeps its id, so it can be followed across samples.
assert.equal(new Set(add.samples.map(s => s.thumbnails.map(t => t.id).join())).size, 1);

// The strip appearing and going, from two workspaces with it hidden.
assert.deepEqual([appear.name, disappear.name], ['strip-appear', 'strip-disappear']);
for (const [d, ends] of [[appear, [0, 1]], [disappear, [1, 0]]]) {
    assert.deepEqual(d.samples.map(s => s.t_ms), TIMES);
    assert.deepEqual(steps(d), [['expand-fraction', 0, DURATION, 'EASE_OUT_QUAD']]);
    close(d.samples.map(s => s.strip.expand_fraction), ramp.map(p => ends[0] + (ends[1] - ends[0]) * p));
    assert.equal(d.samples.at(-1).strip.visible, Boolean(ends[1]));
    assert.equal(d.settled.strip.visible, Boolean(ends[1]));
    assert.deepEqual(d.settled.card.rect, [1, 2, 3, 4]);
}
assert.deepEqual([appear.settled.n_workspaces, disappear.settled.n_workspaces], [3, 2]);
assert.deepEqual(appear.settled.previews.map(p => [p.id, p.workspace]), [[0, 1], [1, 0], [2, 0]]);
assert.deepEqual(disappear.settled.previews.map(p => p.workspace), [0, 0, 0]);
