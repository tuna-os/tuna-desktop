// tests/gnome-reference/desktop-motion.js run against a fake GNOME.
//
// Usage: node tuna-desktop-motion-tests.mjs OUT
//
// The script's imports become arguments. The fakes keep what it relies on:
// Clutter's paused, delayed and seeked timelines, and which actor GNOME eases
// when. The timings are MADE UP, not GNOME's. The complete run's record and
// frames are left in OUT, for the caller to hand to the distiller; they are
// not GNOME output and must never be used as a reference.
import assert from 'node:assert/strict';
import {mkdirSync, readFileSync, writeFileSync} from 'node:fs';

const OUT = process.argv[2];
const source = readFileSync(new URL('../../tests/gnome-reference/desktop-motion.js', import.meta.url), 'utf8')
    .replace(/^import .*;$/gm, '').replace(/^export /gm, '');

const PORTAL = 'org.freedesktop.impl.portal.desktop.gnome';

// broken: 'corner' (GNOME made none), 'flash' (the service refuses).
// owner: the process that has the portal's bus name first, as {replaceable,
// lookup}; lookup is what the bus and /proc tell about it: 'full', 'no-pid',
// 'no-cmdline' or 'none'.
function load({broken = null, owner = null} = {}) {
    const files = new Map(), lines = [], seeks = [];
    const settings = {};
    let time = 0;
    const waiting = [];
    const sleep = async ms => {
        time += ms;
        for (const w of waiting.splice(0))
            w.at <= time ? w.run() : waiting.push(w);
    };

    // A Clutter.PropertyTransition: linear, and silent until its delay is over.
    class Transition {
        constructor(actor, key, target, {duration, delay = 0, mode}) {
            Object.assign(this, {actor, key, target, duration, delay, mode, from: actor[key], elapsed: 0, playing: true});
        }
        pause() { this.playing = false; }
        get_duration() { return this.duration; }
        get_delay() { return this.delay; }
        get_progress_mode() { return this.mode; }
        advance(ms) { this.elapsed = ms; }
        emit(signal, ms) {
            assert.equal(signal, 'new-frame');
            assert(!this.playing, 'seeked a running transition');
            assert(ms >= 0 && ms <= this.duration && ms === this.elapsed);
            seeks.push([this.actor.name, this.key, ms]);
            this.actor[this.key] = this.from + (this.target - this.from) * ms / this.duration;
        }
        start() {
            this.playing = true;
            this.actor[this.key] = this.target;
            this.actor.transitions.delete(this.key.replaceAll('_', '-'));
            this.onComplete?.();
        }
    }
    class Actor {
        constructor(name, props = {}) {
            Object.assign(this, {name, transitions: new Map(), opacity: 255, scale_x: 1, scale_y: 1, x: 0, y: 0,
                translation_x: 0, translation_y: 0, width: 52, height: 52, pivot_point: {x: 0, y: 0}}, props);
        }
        ease({duration, delay, mode, onComplete, ...targets}) {
            for (const [key, target] of Object.entries(targets))
                this.transitions.set(key.replaceAll('_', '-'), new Transition(this, key, target, {duration, delay, mode}));
            [...this.transitions.values()][0].onComplete = onComplete;
        }
        ease_property() { assert.fail('unused'); }
        get_transition(name) { return this.transitions.get(name) ?? null; }
    }
    class Adjustment {
        constructor() { Object.assign(this, {name: 'overview', value: 0, transitions: new Map()}); }
        ease(value, params) { this.transitions.set('value', new Transition(this, 'value', value, params)); }
        get_transition(name) { return this.transitions.get(name) ?? null; }
    }
    class Flashspot extends Actor {
        get_theme_node() {
            return {get_background_color: () => ({red: 255, green: 255, blue: 255, alpha: 255})};
        }
    }

    const mode = {EASE_IN_QUAD: 2, EASE_OUT_QUAD: 3};
    const overview = {
        visible: true, animationInProgress: false, adjustment: new Adjustment(),
        hide() { this.visible = false; },
        show() { this.visible = true; this.adjustment.ease(1, {duration: 200, mode: mode.EASE_OUT_QUAD}); },
    };
    const uri = file => ({get_uri: () => file});
    const backgroundActor = file =>
        new Actor('background', {content: {background: {isLoaded: true, _file: uri(file)}}});
    const manager = {backgroundActor: backgroundActor('file:///initial')};
    const rings = [1, 2, 3].map(i => new Actor(`ring${i}`, {opacity: 0}));
    const corner = {
        _ripples: {_ripple1: rings[0], _ripple2: rings[1], _ripple3: rings[2]},
        _pressureBarrier: {_trigger() {
            overview.show();
            rings.forEach((ring, i) => {
                const timing = {delay: [0, 60, 300][i], duration: [800, 900, 1000][i]};
                Object.assign(ring, {opacity: 200 - i, scale_x: 0, scale_y: 0});
                ring.ease({opacity: 0, ...timing, mode: mode.EASE_IN_QUAD});
                ring.ease({scale_x: 2, scale_y: 2, ...timing, mode: mode.EASE_OUT_QUAD});
            });
        }},
    };
    // Unsafe mode puts an icon in the top bar for as long as it is on (panel.js)
    // and a notification banner that outlives it (main.js).
    let unsafe = false, unsafeBanner = false;
    const context = {
        get unsafe_mode() { return unsafe; },
        set unsafe_mode(on) { unsafe = on; unsafeBanner ||= on; },
    };
    // The service's caller check: unsafe mode, or an allowed bus name.
    const owned = new Set();
    const session = {
        own_name(name, flags, acquired, lost) {
            assert(flags & 4, 'would wait in the queue of a taken name');
            waiting.push({at: time + 50, run: () => {
                // The bus replaces an owner only if both sides asked for it.
                if (owner && !(owner.replaceable && flags & 2))
                    return lost();
                owner = null;
                owned.add(name);
                acquired();
            }});
            return name;
        },
        unown_name: name => void owned.delete(name),
    };
    const askBus = (method, [name]) => {
        const known = {
            GetNameOwner: owner && owner.lookup !== 'none' && name === PORTAL && ':1.32',
            GetConnectionUnixProcessID: owner?.lookup !== 'no-pid' && name === ':1.32' && 351,
        }[method];
        if (!known)
            throw new Error(`fake bus: ${method} failed`);
        return {deepUnpack: () => [known]};
    };
    session.call = (destination, _path, _iface, method, {values}) => new Promise((resolve, reject) => {
        if (destination === 'org.freedesktop.DBus')
            return resolve(askBus(method, values));
        if (!unsafe && !owned.has(PORTAL))
            return reject(new Error(`${method} is not allowed`));
        assert.equal(values.at(-2), true, 'flash is on');
        if (broken === 'flash')
            return reject(new Error('fake refusal'));
        const [x, y, width, height] = method === 'ScreenshotArea' ? values : [0, 0, 1280, 800];
        // The picture is taken a little later, and answered after the flash.
        waiting.push({at: time + 250, run: () => new Flashspot('flash', {x, y, width, height}).ease({
            opacity: 0, duration: 400, mode: mode.EASE_OUT_QUAD,
            onComplete: () => resolve({deepUnpack: () => [true, values.at(-1)]}),
        })});
    });

    const fakes = {
        Clutter: {AnimationMode: mode, Actor},
        St: {Adjustment},
        Flashspot,
        Gio: {
            _promisify() {},
            DBus: {session},
            BusNameOwnerFlags: {REPLACE: 2, DO_NOT_QUEUE: 4},
            DBusCallFlags: {NONE: 0},
            FileCreateFlags: {NONE: 0},
            File: {new_for_path: path => ({replace: () => ({write: () => files.set(path, 'fake frame'), close() {}})})},
            Settings: class {
                set_string(key, value) {
                    settings[key] = value;
                    const old = manager.backgroundActor;
                    manager.backgroundActor = backgroundActor(value);
                    old.ease({opacity: 0, duration: 900, mode: mode.EASE_OUT_QUAD});
                }
            },
        },
        GLib: {
            getenv: () => null,
            get_tmp_dir: () => '/tmp',
            Variant: class { constructor(type, values) { Object.assign(this, {type, values}); } },
            file_set_contents: (path, text) => files.set(path, text),
            file_get_contents: path => {
                if (path !== '/proc/351/cmdline' || owner?.lookup !== 'full')
                    throw new Error(`fake: cannot read ${path}`);
                return [true, new TextEncoder().encode('/usr/libexec/fake-portal\0--verbose\0')];
            },
        },
        Shell: {Screenshot: class {
            async screenshot(_cursor, stream) {
                assert(!unsafe, 'the unsafe-mode icon is in the frame');
                assert(!unsafeBanner, 'the unsafe-mode notification is in the frame');
                stream.write();
            }
        }},
        Config: {PACKAGE_VERSION: '51.fake'},
        Main: {overview, layoutManager: {
            primaryIndex: 0, _bgManagers: [manager], hotCorners: broken === 'corner' ? [] : [corner],
        }},
        Scripting: {sleep, disableHelperAutoExit: async () => {}},
        global: {
            context, screen_width: 1280, screen_height: 800,
            stage: {connect: (_name, callback) => void queueMicrotask(callback), disconnect() {}, queue_redraw() {}},
        },
        print: line => lines.push(line),
        printerr() {},
    };
    const run = new Function(...Object.keys(fakes), `"use strict";\n${source}\nreturn run;`)(...Object.values(fakes));
    return {run, files, lines, seeks, settings, owned, saved: () => JSON.parse(files.get('/out/desktop-motion.json'))};
}

const at = (family, ms) => family.samples.find(s => s.t_ms === ms).actors;
const tests = {
    async 'every family is sampled on its own timeline'() {
        const fake = load();
        await fake.run();
        const {families, error} = fake.saved();
        assert.equal(error, undefined);
        assert(fake.lines.includes('GREF desktop motion done'));
        assert.equal(fake.owned.size, 0, 'the bus name is given back');
        assert.deepEqual(Object.keys(families), ['flash-screen', 'flash-area', 'wallpaper', 'ripples']);

        const {flash} = at(families['flash-area'], 0);
        assert.deepEqual([flash.opacity, flash.color, flash.position, flash.size],
            [255, [255, 255, 255, 255], [320, 200], [400, 300]]);
        assert.equal(at(families['flash-screen'], 500).flash.opacity, 0);
        assert.deepEqual(families['flash-screen'].transitions,
            [{actor: 'flash', property: 'opacity', duration_ms: 400, delay_ms: 0, mode: 'EASE_OUT_QUAD'}]);

        const {wallpaper, ripples} = families;
        assert.equal(fake.settings['picture-uri'], wallpaper.to);
        assert.deepEqual(wallpaper.samples.map(s => s.actors.incoming.opacity), [255, 255, 255, 255, 255]);
        assert.deepEqual([at(wallpaper, 0).outgoing.opacity, at(wallpaper, 1000).outgoing.opacity], [255, 0]);

        // A ring stays put for its delay, then runs from its own start.
        assert.equal(ripples.transitions.length, 9);
        assert.equal(ripples.transitions.find(t => t.actor === 'ring3').delay_ms, 300);
        assert.deepEqual([0, 200, 350, 1350].map(ms => at(ripples, ms).ring3.scale[0]), [0, 0, 0.1, 2]);
        assert.equal(at(ripples, 200).ring1.scale[0], 0.5);
        assert(!fake.seeks.some(([name, , ms]) => name === 'ring3' && ms === 0), 'touched ring3 within its delay');
        // The overview the corner opens is held at the same times.
        assert(fake.seeks.some(([name, , ms]) => name === 'overview' && ms === 100));

        mkdirSync(OUT, {recursive: true});
        for (const [path, text] of fake.files)
            writeFileSync(path.replace(/^\/out/, OUT), text);
    },
    async 'a family GNOME does not start is recorded and the others still run'() {
        const fake = load({broken: 'corner'});
        await assert.rejects(fake.run(), /GNOME made no hot corner/);
        const saved = fake.saved();
        assert.deepEqual([saved.stage, saved.error], ['ripples', 'GNOME made no hot corner']);
        assert.equal(saved.families.ripples.error, saved.error);
        assert.equal(saved.families.wallpaper.samples.length, 5);
        assert(!fake.lines.includes('GREF desktop motion done'));
    },
    async 'a refused screenshot names the refusal'() {
        const fake = load({broken: 'flash'});
        await assert.rejects(fake.run(), /Screenshot failed: fake refusal/);
        const saved = fake.saved();
        assert.equal(saved.stage, 'flash-screen');
        assert.match(saved.families['flash-area'].error, /ScreenshotArea failed: fake refusal/);
        assert.equal(saved.families.ripples.samples.length, 11);
        assert.equal(fake.owned.size, 0, 'the bus name is given back');
    },
    async 'a taken portal name is recorded and the others still run'() {
        const fake = load({owner: {lookup: 'full'}});
        const error = `could not own ${PORTAL}: owned by :1.32, pid 351, /usr/libexec/fake-portal --verbose`;
        await assert.rejects(fake.run(), {message: error});
        const saved = fake.saved();
        assert.deepEqual([saved.stage, saved.error], ['flash-screen', error]);
        assert.equal(saved.families['flash-area'].error, error);
        assert.equal(saved.families.wallpaper.samples.length, 5);
        assert.equal(saved.families.ripples.samples.length, 11);
    },
    async 'a failing owner lookup keeps the original error and what was found'() {
        for (const [lookup, found] of [
            ['none', ''], ['no-pid', ': owned by :1.32'], ['no-cmdline', ': owned by :1.32, pid 351'],
        ])
            await assert.rejects(load({owner: {lookup}}).run(), {message: `could not own ${PORTAL}${found}`});
    },
    async 'an owner that allows replacement gives the portal name up'() {
        const fake = load({owner: {replaceable: true, lookup: 'full'}});
        await fake.run();
        const {families, error} = fake.saved();
        assert.equal(error, undefined);
        assert.equal(families['flash-screen'].samples.length, 5);
        assert.equal(families['flash-area'].samples.length, 5);
        assert.equal(fake.owned.size, 0, 'the bus name is given back');
    },
};
let failed = 0;
for (const [name, test] of Object.entries(tests)) {
    try {
        await test();
    } catch (error) {
        failed++;
        console.error(`FAIL desktop-motion.js: ${name}\n${error.stack}`);
    }
}
process.exitCode = failed ? 1 : 0;
