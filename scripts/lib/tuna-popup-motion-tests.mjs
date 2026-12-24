// tests/gnome-reference/popup-motion.js run against a fake GNOME.
//
// Usage: node tuna-popup-motion-tests.mjs OUT
//
// The script's imports become arguments. The fakes keep what it relies on:
// Clutter's paused and seeked timelines, the second step GNOME starts only when
// a submenu's first one completes, and the keys and timers that bring up the
// switcher and its thumbnails. The timings and sizes are MADE UP, not GNOME's,
// except that each step lasts as long as the script's sample times assume. The
// complete run's record and frames are left in OUT, for the caller to hand to
// the distiller; they are not GNOME output and must never be used as a reference.
import assert from 'node:assert/strict';
import {mkdirSync, readFileSync, writeFileSync} from 'node:fs';

const OUT = process.argv[2];
const source = readFileSync(new URL('../../tests/gnome-reference/popup-motion.js', import.meta.url), 'utf8')
    .replace(/^import .*;$/gm, '').replace(/^export /gm, '');
const FAMILIES = ['quick-submenu-open', 'quick-submenu-close', 'switcher-thumbnails-in', 'switcher-popup-out'];

// broken: 'submenu' (it does not open), 'window' (only one test window maps),
// 'frame' (the first submenu frame cannot be taken).
function load({broken = null} = {}) {
    const files = new Map(), lines = [], held = new Set();
    let time = 0, timers = [], lastId = 0, windows = 0;
    const later = (ms, run) => timers.push({id: ++lastId, at: time + ms, run});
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
            assert.equal(this.actor.transitions.get(this.key), this, 'seeked a finished transition');
            this.actor[this.key] = this.from + (this.target - this.from) * ms / this.duration;
        }
        start() {
            this.playing = true;
            later(this.duration - this.elapsed, () => {
                if (!this.playing || this.actor.transitions.get(this.key) !== this)
                    return;
                this.actor[this.key] = this.target;
                this.actor.transitions.delete(this.key);
                this.onComplete?.();
            });
        }
    }
    class Actor {
        constructor(props = {}) {
            Object.assign(this, {transitions: new Map(), opacity: 255, x: 0, y: 0, translation_x: 0,
                translation_y: 0, width: 300, height: 80}, props);
        }
        ease({duration, mode = 3, onComplete, ...targets}) {
            for (const [key, target] of Object.entries(targets))
                this.ease_property(key, target, {duration, mode});
            this.transitions.get(Object.keys(targets).at(-1)).onComplete = onComplete;
        }
        ease_property(key, target, params) {
            this.transitions.set(key, new Transition(this, key, target, params));
        }
        get_transition(name) { return this.transitions.get(name) ?? null; }
    }
    class Adjustment { ease() { assert.fail('unused'); } }

    // quickSettings.js: the menu, its dim, and a toggle's submenu.
    const DIM = '@effects.dim.brightness';
    const boxPointer = new Actor({[DIM]: 127, get_effect: name => name === 'dim'
        ? {brightness: {get red() { return boxPointer[DIM]; }}} : null});
    const toggles = [];
    const quickMenu = {
        isOpen: false, _boxPointer: boxPointer,
        open() { this.isOpen = true; },
        close() {
            this.isOpen = false;
            toggles.forEach(t => t.menu.close());
        },
    };
    class QuickToggleMenu {
        isOpen = false;
        actor = new Actor({height: 0});
        box = new Actor({height: 120});
        setHeader() {}
        addAction() {}
        open(params) {
            assert.equal(params, undefined, 'the default is animated');
            assert(quickMenu.isOpen, 'the submenu is inside the open menu');
            if (broken === 'submenu')
                return;
            this.isOpen = true;
            boxPointer.ease_property(DIM, 76, {duration: 400, mode: 3});
            this.box.opacity = 0;
            this.actor.ease({height: 120, duration: 200,
                onComplete: () => this.box.ease({opacity: 255, duration: 200})});
        }
        close() {
            if (!this.isOpen)
                return;
            this.isOpen = false;
            boxPointer.ease_property(DIM, 127, {duration: 400, mode: 3});
            this.box.ease({opacity: 0, duration: 200,
                onComplete: () => this.actor.ease({height: 0, duration: 200})});
        }
    }
    const QuickSettings = {
        QuickMenuToggle: class { menu = new QuickToggleMenu(); },
        SystemIndicator: class { quickSettingsItems = []; },
    };

    // altTab.js and switcherPopup.js, driven by the keys.
    const uiGroup = {children: [], get_children() { return this.children; }};
    class AppSwitcherPopup extends Actor {}
    const keys = new Set();
    const Clutter = {
        AnimationMode: {EASE_OUT_QUAD: 3}, Actor,
        KEY_Alt_L: 'alt', KEY_Tab: 'tab', KeyState: {PRESSED: 1, RELEASED: 0},
        InputDeviceType: {KEYBOARD_DEVICE: 1},
    };
    const popup = () => uiGroup.children[0];
    const keyboard = {notify_keyval(_time, key, state) {
        if (state === Clutter.KeyState.PRESSED) {
            keys.add(key);
            if (key !== 'tab' || !keys.has('alt') || popup())
                return;
            assert(!quickMenu.isOpen, 'quick settings still holds the grab');
            const actor = new AppSwitcherPopup({opacity: 0, width: 1280, height: 800, _thumbnails: null});
            uiGroup.children.push(actor);
            later(150, () => (actor.opacity = 255));
            later(500, () => {
                if (windows < 2)
                    return;
                actor._thumbnails = new Actor({x: 400, y: 500, opacity: 0});
                actor._thumbnails.ease({opacity: 255, duration: 100});
            });
        } else {
            keys.delete(key);
            if (key === 'alt' && popup()) {
                const actor = popup();
                actor.ease({opacity: 0, duration: 100, onComplete: () => (uiGroup.children = [])});
            }
        }
    }};

    const fakes = {
        GLib: {
            getenv: () => null,
            get_monotonic_time: () => time,
            file_set_contents: (path, text) => files.set(path, text),
        },
        Clutter,
        St: {Adjustment},
        AltTab: {AppSwitcherPopup},
        QuickSettings,
        Gio: {
            _promisify() {},
            FileCreateFlags: {NONE: 0},
            File: {new_for_path: path => ({replace: () => ({write: () => files.set(path, 'fake frame'), close() {}})})},
        },
        Shell: {Screenshot: class {
            async screenshot(_cursor, stream) {
                if (broken === 'frame' && toggles[0]?.menu.isOpen) {
                    broken = null;
                    throw new Error('fake frame boom');
                }
                await sleep(700);
                stream.write();
            }
        }},
        Config: {PACKAGE_VERSION: '51.fake'},
        Main: {
            uiGroup,
            panel: {statusArea: {quickSettings: {
                menu: quickMenu,
                addExternalIndicator: indicator => toggles.push(...indicator.quickSettingsItems),
            }}},
            overview: {visible: true, animationInProgress: false, hide() { this.visible = false; }},
        },
        Scripting: {
            sleep,
            disableHelperAutoExit: async () => {},
            createTestWindow: async () => {
                if (broken !== 'window' || windows === 0)
                    windows++;
            },
            waitTestWindows: async () => {},
        },
        global: {stage: {
            connect: (_name, callback) => void queueMicrotask(callback), disconnect() {}, queue_redraw() {},
            context: {get_backend: () => ({get_default_seat: () => ({create_virtual_device: () => keyboard})})},
        }},
        print: line => lines.push(line),
        printerr() {},
    };
    const run = new Function(...Object.keys(fakes), `"use strict";\n${source}\nreturn run;`)(...Object.values(fakes));
    return {run, files, lines, keys, quickMenu, toggles, uiGroup, held,
        saved: () => JSON.parse(files.get('/out/popup-motion.json'))};
}

const values = (family, actor, value) => family.samples.map(s => value(s.actors[actor]));
const opacity = a => a.opacity, height = a => a.size[1], dim = a => a.dim;
const ends = list => [list[0], list.at(-1)];
const tests = {
    async 'every family is sampled from its start to its end'() {
        const fake = load();
        await fake.run();
        const {families, error} = fake.saved();
        assert.equal(error, undefined);
        assert(fake.lines.includes('GREF popup motion done'));
        assert.deepEqual(Object.keys(families), FAMILIES);
        const open = families['quick-submenu-open'], close = families['quick-submenu-close'];
        assert.deepEqual(open.samples.map(s => s.t_ms), [0, 50, 100, 150, 200, 250, 300, 350, 400]);
        // The height first, then the content; the dim spans both.
        assert.deepEqual(values(open, 'submenu', height), [0, 30, 60, 90, 120, 120, 120, 120, 120]);
        assert.deepEqual(values(open, 'content', opacity), [0, 0, 0, 0, 0, 63.75, 127.5, 191.25, 255]);
        assert.deepEqual(ends(values(open, 'menu', dim)), [127, 76]);
        assert.deepEqual(values(close, 'content', opacity), [255, 191.25, 127.5, 63.75, 0, 0, 0, 0, 0]);
        assert.deepEqual(values(close, 'submenu', height), [120, 120, 120, 120, 120, 90, 60, 30, 0]);
        assert.deepEqual(ends(values(close, 'menu', dim)), [76, 127]);
        assert.deepEqual(open.transitions.map(t => [t.actor, t.property, t.start_ms, t.duration_ms]),
            [['submenu', 'height', 0, 200], ['content', 'opacity', 200, 200], ['menu', '@effects.dim.brightness', 0, 400]]);
        assert.deepEqual(close.transitions.map(t => [t.actor, t.property, t.start_ms]),
            [['submenu', 'height', 200], ['content', 'opacity', 0], ['menu', '@effects.dim.brightness', 0]]);

        const strip = families['switcher-thumbnails-in'], out = families['switcher-popup-out'];
        assert.deepEqual(values(strip, 'thumbnails', opacity), [0, 63.75, 127.5, 191.25, 255]);
        assert.deepEqual(values(strip, 'popup', opacity), [255, 255, 255, 255, 255]);
        assert.deepEqual(values(out, 'popup', opacity), [255, 191.25, 127.5, 63.75, 0]);

        // Nothing is left up, and no key is left held.
        assert.deepEqual([fake.quickMenu.isOpen, fake.uiGroup.children.length, fake.keys.size], [false, 0, 0]);
        assert.equal(fake.toggles.length, 1);

        mkdirSync(OUT, {recursive: true});
        for (const [path, text] of fake.files)
            writeFileSync(path.replace(/^\/out/, OUT), text);
    },
    async 'a submenu that does not open fails its families only'() {
        const fake = load({broken: 'submenu'});
        await assert.rejects(fake.run(), /timed out waiting for GNOME to start the transition; it started none/);
        const {stage, families} = fake.saved();
        assert.equal(stage, 'quick-submenu-open');
        assert.match(families['quick-submenu-close'].error, /timed out waiting for the submenu to open/);
        for (const name of FAMILIES.slice(2))
            assert.equal(families[name].samples.length, 5, name);
        assert(!fake.lines.includes('GREF popup motion done'));
    },
    async 'one window has no thumbnails, and the popup still fades out'() {
        const fake = load({broken: 'window'});
        await assert.rejects(fake.run(), /timed out waiting/);
        const {stage, families} = fake.saved();
        assert.equal(stage, 'switcher-thumbnails-in');
        assert.equal(families['switcher-popup-out'].samples.length, 5);
        assert.equal(fake.keys.size, 0);
    },
    async 'a failed frame does not stop the families after it'() {
        const fake = load({broken: 'frame'});
        await assert.rejects(fake.run(), /fake frame boom/);
        const {stage, families} = fake.saved();
        assert.equal(stage, 'quick-submenu-open');
        assert.equal(families['quick-submenu-close'].samples.length, 9);
        assert.equal(families['switcher-popup-out'].samples.length, 5);
    },
};
let failed = 0;
for (const [name, test] of Object.entries(tests)) {
    try {
        await test();
    } catch (error) {
        failed++;
        console.error(`FAIL popup-motion.js: ${name}\n${error.stack}`);
    }
}
process.exitCode = failed ? 1 : 0;
