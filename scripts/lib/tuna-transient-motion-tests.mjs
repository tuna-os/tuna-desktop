// tests/gnome-reference/transient-motion.js run against a fake GNOME.
//
// Usage: node tuna-transient-motion-tests.mjs OUT
//
// The script's imports become arguments. The fakes keep what it relies on:
// Clutter's paused and seeked timelines, which actor GNOME eases when, and the
// timers that would hide a surface while its frames are taken. The timings and
// distances are MADE UP, not GNOME's. The complete run's record and frames are
// left in OUT, for the caller to hand to the distiller; they are not GNOME
// output and must never be used as a reference.
import assert from 'node:assert/strict';
import {mkdirSync, readFileSync, writeFileSync} from 'node:fs';

const OUT = process.argv[2];
const source = readFileSync(new URL('../../tests/gnome-reference/transient-motion.js', import.meta.url), 'utf8')
    .replace(/^import .*;$/gm, '').replace(/^export /gm, '');
const FAMILIES = ['panel-menu-open', 'panel-menu-close', 'osd-show', 'osd-level', 'osd-hide',
    'banner-in', 'banner-out', 'modal-open', 'modal-close'];

// broken: 'menu' (it does not open), 'grab' (the dialog is refused), 'frame'
// (the first OSD frame cannot be taken).
function load({broken = null} = {}) {
    const files = new Map(), lines = [];
    let time = 0, timers = [], lastId = 0;
    const later = (ms, run) => {
        timers.push({id: ++lastId, at: time + ms, run});
        return lastId;
    };
    const sleep = async ms => {
        time += ms;
        const due = timers.filter(t => t.at <= time);
        timers = timers.filter(t => t.at > time);
        due.forEach(t => t.run());
    };

    // A Clutter.PropertyTransition, linear; it ends by itself unless paused.
    class Transition {
        constructor(actor, key, target, {duration, mode}) {
            Object.assign(this, {actor, key, target, duration, mode, from: actor[key], elapsed: 0});
            this.start();
        }
        pause() { this.playing = false; }
        get_duration() { return this.duration; }
        get_delay() { return 0; }
        get_progress_mode() { return this.mode; }
        advance(ms) { this.elapsed = ms; }
        emit(signal, ms) {
            assert.equal(signal, 'new-frame');
            assert(!this.playing, 'seeked a running transition');
            assert(ms >= 0 && ms <= this.duration && ms === this.elapsed);
            this.actor[this.key] = this.from + (this.target - this.from) * ms / this.duration;
        }
        start() {
            this.playing = true;
            later(this.duration - this.elapsed, () => {
                const name = this.key.replaceAll('_', '-');
                if (!this.playing || this.actor.transitions.get(name) !== this)
                    return;
                this.actor[this.key] = this.target;
                this.actor.transitions.delete(name);
                this.onComplete?.();
            });
        }
    }
    class Actor {
        constructor(props = {}) {
            Object.assign(this, {transitions: new Map(), visible: false, opacity: 255, scale_x: 1, scale_y: 1,
                x: 0, y: 0, translation_x: 0, translation_y: 0, width: 200, height: 80, pivot_point: {x: 0, y: 0}}, props);
        }
        ease({duration, mode, onComplete, ...targets}) {
            for (const [key, target] of Object.entries(targets))
                this.ease_property(key, target, {duration, mode});
            [...this.transitions.values()].at(-1).onComplete = onComplete;
        }
        ease_property(key, target, params) {
            this.transitions.set(key.replaceAll('_', '-'), new Transition(this, key, target, params));
        }
        get_transition(name) { return this.transitions.get(name) ?? null; }
    }
    class ModalDialog extends Actor {}
    class Adjustment { ease() { assert.fail('unused'); } }
    const mode = {EASE_OUT_QUAD: 3, EASE_OUT_BACK: 24};
    const quad = {duration: 90, mode: mode.EASE_OUT_QUAD};

    // popupMenu.js and boxpointer.js.
    const boxPointer = new Actor({x: 440, y: 32});
    const menu = {
        isOpen: false, actor: boxPointer,
        open(params) {
            assert.equal(params, undefined, 'the default is the full animation');
            if (broken === 'menu')
                return;
            this.isOpen = true;
            Object.assign(boxPointer, {visible: true, opacity: 0, scale_x: 0.9, scale_y: 0.9, translation_y: -9, pivot_point: {x: 0.5, y: 0}});
            boxPointer.ease({opacity: 255, scale_x: 1, scale_y: 1, translation_y: 0, ...quad, duration: 140});
        },
        close(params) {
            assert.equal(params, undefined, 'the default is the full animation');
            assert(this.isOpen);
            this.isOpen = false;
            boxPointer.ease({opacity: 0, scale_x: 0.9, scale_y: 0.9, translation_y: -9, ...quad, duration: 140,
                onComplete: () => (boxPointer.visible = false)});
        },
    };

    // osdWindow.js: every show arms a timeout that hides the OSD.
    const osd = new Actor({x: 540, y: 700, _hideTimeoutId: 0, _level: new Actor({value: 0})});
    osd._hide = () => {
        osd._hideTimeoutId = 0;
        osd.ease({opacity: 0, ...quad, onComplete: () => (osd.visible = false)});
    };
    const osdWindowManager = {
        _osdWindows: [osd],
        showAll(icon, _label, level, maxLevel) {
            assert(icon && level <= maxLevel);
            if (osd.visible)
                osd._level.ease_property('value', level, quad);
            else
                osd._level.value = level;
            if (!osd.visible) {
                Object.assign(osd, {visible: true, opacity: 0});
                osd.ease({opacity: 255, ...quad});
            }
            GLib.source_remove(osd._hideTimeoutId);
            osd._hideTimeoutId = later(1500, osd._hide);
        },
        hideAll() {
            if (!osd._hideTimeoutId)
                return;
            GLib.source_remove(osd._hideTimeoutId);
            osd._hide();
        },
    };

    // messageTray.js: hidden, showing, shown, hiding.
    const bin = new Actor({x: 400});
    const messageTray = {
        _bannerBin: bin, _notificationState: 0,
        show() {
            this._notificationState = 1;
            Object.assign(bin, {opacity: 0, y: -80, scale_x: 0.8, scale_y: 0.8, pivot_point: {x: 0.5, y: 0.5}});
            bin.ease({opacity: 255, ...quad, duration: 180});
            bin.ease({y: 0, scale_x: 1, scale_y: 1, duration: 180, mode: mode.EASE_OUT_BACK,
                onComplete: () => (this._notificationState = 2)});
        },
        _expireNotification() {
            assert.equal(this._notificationState, 2, 'only a shown banner expires');
            this._notificationState = 3;
            bin.ease({opacity: 0, y: -80, duration: 180, mode: mode.EASE_OUT_BACK,
                onComplete: () => (this._notificationState = 0)});
        },
    };

    // modalDialog.js and lightbox.js: 0 opened, 1 closed, 2 opening, 3 closing.
    // The lightbox is lit at once and fades with the dialog it is in.
    const radial = {brightness: 1, sharpness: 0};
    const dialog = new ModalDialog({state: 1, width: 1280, height: 800,
        _lightbox: new Actor({width: 1280, height: 800, get_effect: name => name === 'radial' ? radial : null})});
    const session = {
        unique_name: ':1.fake',
        async call(name, _path, _iface, method) {
            if (method === 'Notify') {
                assert.equal(name, 'org.freedesktop.Notifications');
                later(120, () => messageTray.show());
            } else if (method === 'Open') {
                if (broken === 'grab')
                    throw new Error('fake grab refusal');
                Object.assign(radial, {brightness: 0.6, sharpness: 0.8});
                Object.assign(dialog, {state: 2, visible: true, opacity: 0});
                dialog.ease({opacity: 255, ...quad, onComplete: () => (dialog.state = 0)});
            } else {
                assert.equal(method, 'Close');
                assert.equal(dialog.state, 0);
                dialog.state = 3;
                dialog.ease({opacity: 0, ...quad, onComplete: () => (dialog.state = 1)});
            }
        },
    };

    const GLib = {
        PRIORITY_DEFAULT: 0, SOURCE_REMOVE: false,
        getenv: () => null,
        Variant: class { constructor(type, values) { Object.assign(this, {type, values}); } },
        file_set_contents: (path, text) => files.set(path, text),
        timeout_add_seconds: (_priority, seconds, run) => later(seconds * 1000, run),
        source_remove: id => (timers = timers.filter(t => t.id !== id)),
    };
    const fakes = {
        GLib,
        Clutter: {AnimationMode: mode, Actor},
        St: {Adjustment},
        ModalDialog, DialogState: {OPENED: 0, CLOSED: 1},
        BannerState: {HIDDEN: 0, SHOWN: 2},
        Gio: {
            _promisify() {},
            DBus: {session},
            DBusCallFlags: {NONE: 0},
            FileCreateFlags: {NONE: 0},
            Icon: {new_for_string: name => ({name})},
            File: {new_for_path: path => ({replace: () => ({write: () => files.set(path, 'fake frame'), close() {}})})},
        },
        Shell: {Screenshot: class {
            // Slow, so GNOME's own timers run out between two frames.
            async screenshot(_cursor, stream) {
                if (broken === 'frame' && osd.visible) {
                    broken = null;
                    throw new Error('fake frame boom');
                }
                await sleep(700);
                stream.write();
            }
        }},
        Config: {PACKAGE_VERSION: '51.fake'},
        Main: {
            messageTray, osdWindowManager,
            panel: {statusArea: {dateMenu: {menu}}},
            overview: {visible: true, animationInProgress: false, hide() { this.visible = false; }},
            layoutManager: {primaryIndex: 0},
        },
        Scripting: {sleep, disableHelperAutoExit: async () => {}},
        global: {stage: {connect: (_name, callback) => void queueMicrotask(callback), disconnect() {}, queue_redraw() {}}},
        print: line => lines.push(line),
        printerr() {},
    };
    const run = new Function(...Object.keys(fakes), `"use strict";\n${source}\nreturn run;`)(...Object.values(fakes));
    return {run, files, lines, osd, menu, messageTray, dialog,
        saved: () => JSON.parse(files.get('/out/transient-motion.json'))};
}

const DONE = 'GREF transient motion done';
const values = (family, actor, field) => family.samples.map(s => s.actors[actor][field]);
const ends = (family, actor, field) => [values(family, actor, field)[0], values(family, actor, field).at(-1)];
const tests = {
    async 'every family is sampled from its start to its end'() {
        const fake = load();
        await fake.run();
        const {families, error} = fake.saved();
        assert.equal(error, undefined);
        assert(fake.lines.includes(DONE));
        assert.deepEqual(Object.keys(families), FAMILIES);
        const times = name => families[name].samples.map(s => s.t_ms);
        assert.deepEqual(times('panel-menu-open'), [0, 38, 75, 113, 150]);
        assert.deepEqual(times('osd-level'), [0, 25, 50, 75, 100]);
        assert.deepEqual(times('banner-out'), [0, 50, 100, 150, 200]);
        assert.deepEqual(times('modal-close'), [0, 25, 50, 75, 100]);

        // The position includes the translation; the pivot is GNOME's.
        const open = families['panel-menu-open'], close = families['panel-menu-close'];
        assert.deepEqual(ends(open, 'menu', 'position'), [[440, 23], [440, 32]]);
        assert.deepEqual(ends(close, 'menu', 'position'), [[440, 32], [440, 23]]);
        assert.deepEqual(ends(open, 'menu', 'scale'), [[0.9, 0.9], [1, 1]]);
        assert.deepEqual(values(open, 'menu', 'pivot')[0], [0.5, 0]);
        assert.deepEqual(open.transitions[0],
            {actor: 'menu', property: 'opacity', duration_ms: 140, delay_ms: 0, mode: 'EASE_OUT_QUAD'});

        // GNOME's 1.5 s timeout never hides the OSD while it is sampled.
        assert.deepEqual(ends(families['osd-show'], 'osd', 'opacity'), [0, 255]);
        assert.deepEqual(values(families['osd-level'], 'osd', 'opacity'), [255, 255, 255, 255, 255]);
        const [from, to] = ends(families['osd-level'], 'level', 'value');
        assert(from < to);
        assert.deepEqual(values(families['osd-show'], 'level', 'value'), Array(5).fill(from));
        assert.deepEqual(ends(families['osd-hide'], 'osd', 'opacity'), [255, 0]);

        assert.deepEqual(ends(families['banner-in'], 'banner', 'position'), [[400, -80], [400, 0]]);
        assert.deepEqual(ends(families['banner-out'], 'banner', 'position'), [[400, 0], [400, -80]]);
        assert.deepEqual(new Set(families['banner-in'].transitions.map(t => t.mode)),
            new Set(['EASE_OUT_QUAD', 'EASE_OUT_BACK']));

        assert.deepEqual(ends(families['modal-open'], 'dialog', 'opacity'), [0, 255]);
        assert.deepEqual(ends(families['modal-close'], 'dialog', 'opacity'), [255, 0]);
        assert.deepEqual(values(families['modal-open'], 'lightbox', 'vignette')[0], [0.6, 0.8]);

        // Nothing is left up for the next family, or after the last.
        assert.deepEqual([fake.menu.isOpen, fake.osd.visible, fake.messageTray._notificationState, fake.dialog.state],
            [false, false, 0, 1]);

        mkdirSync(OUT, {recursive: true});
        for (const [path, text] of fake.files)
            writeFileSync(path.replace(/^\/out/, OUT), text);
    },
    async 'a menu that does not open fails its two families only'() {
        const fake = load({broken: 'menu'});
        await assert.rejects(fake.run(), /timed out waiting for GNOME to start the transition; it started none/);
        const saved = fake.saved();
        assert.equal(saved.stage, 'panel-menu-open');
        assert.equal(saved.error, saved.families['panel-menu-open'].error);
        assert.match(saved.families['panel-menu-close'].error, /timed out waiting for the date menu to open/);
        for (const name of FAMILIES.slice(2))
            assert.equal(saved.families[name].samples.length, 5, name);
        assert(!fake.lines.includes(DONE));
    },
    async 'a refused dialog names the refusal'() {
        const fake = load({broken: 'grab'});
        await assert.rejects(fake.run(), /Open failed: fake grab refusal/);
        const saved = fake.saved();
        assert.equal(saved.stage, 'modal-open');
        assert.match(saved.families['modal-close'].error, /Open failed: fake grab refusal/);
        assert.equal(saved.families['banner-out'].samples.length, 5);
    },
    async 'a failed frame does not stop the OSD families after it'() {
        const fake = load({broken: 'frame'});
        await assert.rejects(fake.run(), /fake frame boom/);
        const {stage, error, families} = fake.saved();
        assert.deepEqual([stage, error], ['osd-show', 'fake frame boom']);
        for (const name of FAMILIES.slice(3))
            assert.equal(families[name].samples.length, 5, name);
        assert.deepEqual(ends(families['osd-hide'], 'osd', 'opacity'), [255, 0]);
    },
};
let failed = 0;
for (const [name, test] of Object.entries(tests)) {
    try {
        await test();
    } catch (error) {
        failed++;
        console.error(`FAIL transient-motion.js: ${name}\n${error.stack}`);
    }
}
process.exitCode = failed ? 1 : 0;
