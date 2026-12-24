// tests/gnome-reference/shield-motion.js run against a fake GNOME.
//
// Usage: node tuna-shield-motion-tests.mjs OUT
//
// The script's imports become arguments. The fakes keep what it relies on:
// Clutter's paused, delayed and seeked timelines, an ease() that replaces the
// property's running transition, and the order in which GNOME's screen shield
// eases the curtain. The timings are MADE UP, not GNOME's. The complete run's
// record and frames are left in OUT, for the caller to hand to the distiller;
// they are not GNOME output and must never be used as a reference.
import assert from 'node:assert/strict';
import {mkdirSync, readFileSync, writeFileSync} from 'node:fs';

const OUT = process.argv[2];
const source = readFileSync(new URL('../../tests/gnome-reference/shield-motion.js', import.meta.url), 'utf8')
    .replace(/^import .*;$/gm, '').replace(/^export /gm, '');

const PORTAL = 'org.freedesktop.impl.portal.desktop.gnome';
const HEIGHT = 800;

// broken: 'shield' (GNOME cannot lock), 'service' (it refuses the call),
// 'name' (another process keeps the portal's bus name), 'lower' (the lock
// does not start the curtain).
// lift: the durations of the curtain's eases as it lifts, in GNOME's order.
function load({broken = null, lift = [280, 230]} = {}) {
    const files = new Map(), lines = [], seeks = [], events = [];
    let time = 0;
    const waiting = [];
    const later = (ms, run) => waiting.push({at: time + ms, run});
    const sleep = async ms => {
        time += ms;
        for (const w of waiting.splice(0))
            w.at <= time ? w.run() : waiting.push(w);
    };

    // A Clutter.PropertyTransition: linear, and silent until its delay is over.
    class Transition {
        constructor(actor, key, target, {duration, delay = 0, mode, onComplete}) {
            Object.assign(this, {actor, key, target, duration, delay, mode, onComplete,
                from: actor[key], elapsed: 0, playing: true});
        }
        get current() { return this.actor.get_transition(this.key.replaceAll('_', '-')) === this; }
        pause() { this.playing = false; }
        get_duration() { return this.duration; }
        get_delay() { return this.delay; }
        get_progress_mode() { return this.mode; }
        advance(ms) { this.elapsed = ms; }
        emit(signal, ms) {
            assert.equal(signal, 'new-frame');
            assert(!this.playing, 'seeked a running transition');
            assert(this.current, `seeked ${this.actor.name}'s removed ${this.key} transition`);
            assert(ms >= 0 && ms <= this.duration && ms === this.elapsed);
            seeks.push([this.actor.name, this.key, ms]);
            this.actor[this.key] = this.from + (this.target - this.from) * ms / this.duration;
        }
        start() {
            assert(this.current, `restarted ${this.actor.name}'s removed ${this.key} transition`);
            this.playing = true;
            this.actor[this.key] = this.target;
            this.actor.transitions.delete(this.key.replaceAll('_', '-'));
            this.onComplete?.();
        }
    }
    class Actor {
        constructor(name, props = {}) {
            Object.assign(this, {name, transitions: new Map(), opacity: 255, scale_x: 1, scale_y: 1, x: 0, y: 0,
                translation_x: 0, translation_y: 0, width: 1280, height: HEIGHT}, props);
        }
        ease({duration, delay, mode, onComplete, ...targets}) {
            for (const [key, target] of Object.entries(targets)) {
                const name = key.replaceAll('_', '-');
                this.transitions.delete(name);
                if (duration)
                    this.transitions.set(name, new Transition(this, key, target, {duration, delay, mode, onComplete}));
                else
                    this[key] = target;
            }
        }
        ease_property() { assert.fail('unused'); }
        get_transition(name) { return this.transitions.get(name) ?? null; }
        remove_all_transitions() { this.transitions.clear(); }
    }
    class Adjustment {
        ease() { assert.fail('unused'); }
    }

    const mode = {EASE_IN_QUAD: 2, EASE_OUT_QUAD: 3};
    const black = {short: false, long: false};
    const lightbox = name => ({lightOff: () => (black[name] = false)});
    const curtain = new Actor('curtain'), hint = new Actor('hint', {opacity: 0});
    const shield = {
        active: false, locked: false, _lockDialogGroup: curtain,
        _shortLightbox: lightbox('short'), _longLightbox: lightbox('long'),
        lock(animate) {
            events.push(`lock ${animate}`);
            this.locked = true;
            // The shield is active, and black, a while after the curtain is down.
            const down = () => later(600, () => {
                black.short = this.active = true;
            });
            if (!animate)
                return down();
            if (broken === 'lower')
                return later(1000, down);
            curtain.translation_y = -HEIGHT;
            curtain.remove_all_transitions();
            curtain.ease({translation_y: 0, duration: 240, mode: mode.EASE_OUT_QUAD, onComplete: down});
        },
        deactivate(animate) {
            events.push(`deactivate ${animate}`);
            assert(this.active, 'lifted before the curtain had settled');
            // Eased and then set at once: the held transition is only removed.
            hint.ease({opacity: 255, duration: 90, mode: mode.EASE_OUT_QUAD});
            hint.ease({opacity: 0, duration: 0});
            curtain.remove_all_transitions();
            for (const [i, duration] of lift.entries()) {
                curtain.ease({translation_y: -HEIGHT, duration, mode: mode.EASE_OUT_QUAD, onComplete: () => {
                    assert.equal(i, lift.length - 1, 'a replaced ease completed');
                    this.active = this.locked = false;
                }});
            }
        },
    };
    const screenTransition = new Actor('screen', {visible: false});
    const overview = {visible: true, animationInProgress: false, hide() { this.visible = false; }};

    const owned = new Set();
    const session = {
        own_name(name, flags, acquired, lost) {
            assert(flags & 4, 'would wait in the queue of a taken name');
            later(50, () => {
                if (broken === 'name')
                    return lost();
                owned.add(name);
                acquired();
            });
            return name;
        },
        unown_name: name => void owned.delete(name),
        async call(destination, path, iface, method) {
            assert.deepEqual([destination, path, iface, method],
                ['org.gnome.Shell', '/org/gnome/Shell', 'org.gnome.Shell', 'ScreenTransition']);
            if (broken === 'service' || !owned.has(PORTAL))
                throw new Error(`${method} is not allowed`);
            events.push(method);
            assert(!shield.locked, 'the session is locked');
            Object.assign(screenTransition, {visible: true, opacity: 255});
            screenTransition.ease({opacity: 0, duration: 450, delay: 260, mode: mode.EASE_OUT_QUAD,
                onComplete: () => (screenTransition.visible = false)});
        },
    };

    class Screenshot {
        async screenshot() { assert.fail('an ordinary screenshot is blank while locked'); }
        async screenshot_stage_to_content() {
            assert(!black.short && !black.long, 'the frame is black');
            return [{get_texture: () => ({get_width: () => 1280, get_height: () => HEIGHT})}];
        }
        static async composite_to_stream(...args) { args.at(-1).write(); }
    }
    const fakes = {
        Clutter: {AnimationMode: mode, Actor},
        St: {Adjustment},
        Gio: {
            _promisify() {},
            DBus: {session},
            BusNameOwnerFlags: {REPLACE: 2, DO_NOT_QUEUE: 4},
            DBusCallFlags: {NONE: 0},
            FileCreateFlags: {NONE: 0},
            File: {new_for_path: path => ({replace: () => ({write: () => files.set(path, 'fake frame'), close() {}})})},
        },
        GLib: {getenv: () => null, file_set_contents: (path, text) => files.set(path, text)},
        Shell: {Screenshot},
        Config: {PACKAGE_VERSION: '51.fake'},
        Main: {overview, layoutManager: {screenTransition}, screenShield: broken === 'shield' ? null : shield},
        Scripting: {sleep, disableHelperAutoExit: async () => {}},
        global: {
            stage: {connect: (_name, callback) => void queueMicrotask(callback), disconnect() {}, queue_redraw() {}},
        },
        print: line => lines.push(line),
        printerr() {},
    };
    const run = new Function(...Object.keys(fakes), `"use strict";\n${source}\nreturn run;`)(...Object.values(fakes));
    return {run, files, lines, seeks, events, owned, shield,
        saved: () => JSON.parse(files.get('/out/shield-motion.json'))};
}

const times = family => family.samples.map(s => s.t_ms);
const heights = family => family.samples.map(s => Math.round(s.actors.curtain.translation[1]));
const tests = {
    async 'every family is sampled on the transition in effect'() {
        const fake = load();
        await fake.run();
        const {families, error} = fake.saved();
        assert.equal(error, undefined);
        assert(fake.lines.includes('GREF shield motion done'));
        assert.equal(fake.owned.size, 0, 'the bus name is given back');
        assert.deepEqual(Object.keys(families), ['screen-transition', 'curtain-lower', 'curtain-lift']);
        assert.deepEqual(fake.events, ['ScreenTransition', 'lock true', 'deactivate true']);

        const screen = families['screen-transition'];
        assert.deepEqual(screen.transitions,
            [{actor: 'screen', property: 'opacity', duration_ms: 450, delay_ms: 260, mode: 'EASE_OUT_QUAD'}]);
        assert.deepEqual(times(screen), [0, 250, 375, 500, 625, 750]);
        // Untouched for its delay, then from its own start to its own end.
        assert(!fake.seeks.some(([name, , ms]) => name === 'screen' && ms === 0), 'touched within its delay');
        assert.deepEqual(screen.samples.map(s => Math.round(s.actors.screen.opacity)), [255, 255, 190, 119, 48, 0]);

        const lower = families['curtain-lower'];
        assert.deepEqual(lower.transitions,
            [{actor: 'curtain', property: 'translation-y', duration_ms: 240, delay_ms: 0, mode: 'EASE_OUT_QUAD'}]);
        assert.deepEqual(times(lower), [0, 62, 125, 187, 250]);
        assert.deepEqual(heights(lower), [-800, -593, -383, -177, 0]);
        assert.deepEqual(lower.samples[0].actors.curtain,
            {opacity: 255, translation: [0, -800], position: [0, -800], size: [1280, 800], scale: [1, 1]});

        // Only the second ease counts, and it holds its end.
        const lift = families['curtain-lift'];
        assert.deepEqual(lift.transitions,
            [{actor: 'curtain', property: 'translation-y', duration_ms: 230, delay_ms: 0, mode: 'EASE_OUT_QUAD'}]);
        assert.deepEqual(times(lift), [0, 62, 125, 187, 250, 300]);
        assert.deepEqual(heights(lift), [0, -216, -435, -650, -800, -800]);
        assert(!fake.seeks.some(([name]) => name === 'hint'), 'seeked a removed transition');
        assert(!fake.shield.locked, 'the curtain is gone');

        for (const [name, family] of Object.entries(families)) {
            for (const png of [...family.samples.map(s => s.png), family.settled_png])
                assert(fake.files.has(`/out/${png}`), `${name}: no ${png}`);
        }
        mkdirSync(OUT, {recursive: true});
        for (const [path, text] of fake.files)
            writeFileSync(path.replace(/^\/out/, OUT), text);
    },
    async 'whichever ease GNOME leaves in effect is the one recorded'() {
        for (const lift of [[230, 280], [300]]) {
            const fake = load({lift});
            await fake.run();
            assert.deepEqual(fake.saved().families['curtain-lift'].transitions.map(t => t.duration_ms), [lift.at(-1)]);
        }
    },
    async 'a curtain set without a transition is an error, not a sample'() {
        const fake = load({lift: [280, 0]});
        await assert.rejects(fake.run(), /timed out waiting for GNOME to start the transition; it left none/);
        assert.equal(fake.saved().stage, 'curtain-lift');
    },
    async 'a shell that cannot lock fails both curtain families only'() {
        const fake = load({broken: 'shield'});
        await assert.rejects(fake.run(), /GNOME made no screen shield/);
        const {families, stage, error} = fake.saved();
        assert.deepEqual([stage, error], ['curtain-lower', families['curtain-lower'].error]);
        assert.match(families['curtain-lift'].error, /GNOME made no screen shield/);
        assert.equal(families['screen-transition'].samples.length, 6);
        assert(!fake.lines.includes('GREF shield motion done'));
    },
    async 'a refused call and a taken name are named and the curtain still runs'() {
        for (const [broken, message] of [
            ['service', 'ScreenTransition failed: ScreenTransition is not allowed'],
            ['name', `could not own ${PORTAL}`],
        ]) {
            const fake = load({broken});
            await assert.rejects(fake.run(), {message});
            const {families, stage} = fake.saved();
            assert.equal(stage, 'screen-transition');
            assert.equal(families['screen-transition'].error, message);
            assert.equal(families['curtain-lift'].samples.length, 6);
            assert.equal(fake.owned.size, 0, 'the bus name is given back');
        }
    },
    async 'the lift lowers the curtain itself after a failed lowering'() {
        const fake = load({broken: 'lower'});
        await assert.rejects(fake.run(), /timed out waiting for GNOME to start the transition/);
        const {families, stage} = fake.saved();
        assert.equal(stage, 'curtain-lower');
        assert.equal(families['curtain-lift'].samples.length, 6);
    },
};
let failed = 0;
for (const [name, test] of Object.entries(tests)) {
    try {
        await test();
    } catch (error) {
        failed++;
        console.error(`FAIL shield-motion.js: ${name}\n${error.stack}`);
    }
}
process.exitCode = failed ? 1 : 0;
