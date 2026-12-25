// tests/gnome-reference/message-motion.js run against a fake GNOME.
//
// Usage: node tuna-message-motion-tests.mjs OUT
//
// The script's imports become arguments. The fakes keep what it relies on:
// Clutter's paused and seeked timelines, the message list's item around each
// group and card, and a keyboard key that makes its popup on first use. The
// timings and sizes are MADE UP, not GNOME's, except that each transition
// lasts as long as the script's sample times assume. The complete run's record
// and frames are left in OUT, for the caller to hand to the distiller; they are
// not GNOME output and must never be used as a reference.
import assert from 'node:assert/strict';
import {mkdirSync, readFileSync, writeFileSync} from 'node:fs';

const OUT = process.argv[2];
const source = readFileSync(new URL('../../tests/gnome-reference/message-motion.js', import.meta.url), 'utf8')
    .replace(/^import .*;$/gm, '').replace(/^export /gm, '');
const FAMILIES = ['message-add', 'message-remove', 'card-expand', 'card-collapse',
    'key-popup-open', 'key-popup-close'];
const EXPANSION = '@layout.expansion';

// broken: 'add' (the list does not zoom the item in), 'keyboard' (no key has
// extended keys), 'frame' (the first card frame cannot be taken).
function load({broken = null} = {}) {
    const files = new Map(), lines = [], settings = new Map();
    let time = 0, timers = [], lastId = 0;
    const later = (ms, run) => timers.push({id: ++lastId, at: time + ms, run});
    const sleep = async ms => {
        time += ms;
        const due = timers.filter(t => t.at <= time);
        timers = timers.filter(t => t.at > time);
        due.forEach(t => t.run());
    };

    // A Clutter.PropertyTransition, linear; it ends by itself unless paused.
    class Transition {
        constructor(actor, key, field, target, {duration, mode}) {
            Object.assign(this, {actor, key, field, target, duration, mode, from: actor[field], elapsed: 0});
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
            this.actor[this.field] = this.from + (this.target - this.from) * ms / this.duration;
        }
        start() {
            this.playing = true;
            later(this.duration - this.elapsed, () => {
                if (!this.playing || this.actor.transitions.get(this.key) !== this)
                    return;
                this.actor[this.field] = this.target;
                this.actor.transitions.delete(this.key);
                this.onComplete?.();
            });
        }
    }
    class Actor {
        constructor(props = {}) {
            Object.assign(this, {transitions: new Map(), children: [], mapped: true, opacity: 255,
                x: 0, y: 0, translation_x: 0, translation_y: 0, scale_x: 1, scale_y: 1,
                rotation_angle_z: 0, width: 300, height: 80}, props);
        }
        get_children() { return this.children; }
        is_mapped() { return this.mapped; }
        ease({duration, mode = 3, onComplete, ...targets}) {
            let last = null;
            for (const [field, target] of Object.entries(targets)) {
                // Clutter makes no transition for a value that does not change.
                if (this[field] === target)
                    continue;
                last = field.replaceAll('_', '-');
                this.transitions.set(last, new Transition(this, last, field, target, {duration, mode}));
            }
            this.transitions.get(last).onComplete = onComplete;
        }
        ease_property(key, target, params) {
            this.transitions.set(key, new Transition(this, key, key, target, params));
        }
        get_transition(name) { return this.transitions.get(name) ?? null; }
    }
    class Adjustment { ease() { assert.fail('unused'); } }

    // messageList.js: the list's item around each group, the group's around
    // each card, and a card that expands.
    const zoom = (item, to, onComplete) =>
        item.ease({scale_x: to, scale_y: to, duration: 100, onComplete});
    const card = () => {
        const body = new Actor({height: 20, [EXPANSION]: 0});
        const action = new Actor({scale_y: 0, height: 0});
        const button = new Actor({width: 24, height: 24});
        const message = new Actor({_bodyBin: body, _actionBin: action, _header: {expandButton: button}});
        // LabelExpanderLayout and ScaleLayout size these by what is eased.
        Object.defineProperty(body, 'height', {get: () => 20 + 40 * body[EXPANSION]});
        Object.defineProperty(action, 'height', {get: () => 30 * action.scale_y});
        Object.defineProperty(message, 'height', {get: () => 50 + body.height + action.height});
        const turn = to => {
            body.ease_property(EXPANSION, to, {duration: 200, mode: 3});
            action.ease({scale_y: to, duration: 200});
            button.ease({rotation_angle_z: 180 * to, duration: 200});
        };
        message.expand = animate => { assert(animate && !message.expanded); message.expanded = true; turn(1); };
        message.unexpand = animate => { assert(animate && message.expanded); message.expanded = false; turn(0); };
        return message;
    };
    const view = {_notificationSourceToGroup: new Map()};
    let menuOpen = false;
    const tray = {add(src) {
        assert(menuOpen, 'the list is not on screen');
        const group = new Actor({_notificationToMessage: new Map()});
        const item = new Actor({scale_x: 0, scale_y: 0, children: [group]});
        group.get_parent = () => item;
        view._notificationSourceToGroup.set(src, group);
        src.group = group;
        if (broken !== 'add')
            zoom(item, 1);
    }};
    class Source {
        constructor(params) { Object.assign(this, params); }
        addNotification(notification) {
            const message = card();
            const item = new Actor({children: [message]});
            message.get_parent = () => item;
            this.group._notificationToMessage.set(notification, message);
        }
    }
    class Notification {
        actions = [];
        constructor(params) {
            assert.equal(params.acknowledged, true, 'a banner would cover the list');
            Object.assign(this, params);
        }
        addAction(label) { this.actions.push(label); }
        destroy() {
            const {group} = this.source;
            const item = group.get_parent();
            zoom(group._notificationToMessage.get(this).get_parent(), 0);
            zoom(item, 0, () => view._notificationSourceToGroup.delete(this.source));
        }
    }

    // keyboard.js and boxpointer.js: a key makes its popup on first use.
    const popup = () => new Actor({mapped: false, opacity: 0, y: 500, height: 60});
    const extendedKey = label => {
        const key = new Actor({keyButton: {label}, _extendedKeys: broken === 'keyboard' ? [] : ['é', 'è'], _menu: null});
        key._ensureExtendedKeysPopup = () => (key._menu ??= {actor: popup()});
        key._showSubkeys = () => {
            const {actor} = key._menu;
            assert(!actor.mapped, 'the popup is already open');
            Object.assign(actor, {mapped: true, opacity: 0, translation_y: 6, scale_x: 0.96, scale_y: 0.96});
            actor.ease({opacity: 255, translation_x: 0, translation_y: 0, scale_x: 1, scale_y: 1, duration: 150});
        };
        key._hideSubkeys = () => key._menu.actor.ease({opacity: 0, translation_y: 6, scale_x: 0.96,
            scale_y: 0.96, duration: 150, onComplete: () => (key._menu.actor.mapped = false)});
        return key;
    };
    const keys = [extendedKey('a'), extendedKey('e')];
    keys[0].mapped = false; // on a layer that is not shown
    const keyboardActor = new Actor({children: [new Actor({children: keys})]});

    const keyboard = {
        keyboardActor: null, visible: false,
        open() {
            assert.equal(settings.get('screen-keyboard-enabled'), true);
            assert(!menuOpen, 'the date menu is still open');
            this.visible = true;
        },
    };
    const fakes = {
        GLib: {
            getenv: () => null,
            file_set_contents: (path, text) => files.set(path, text),
        },
        Clutter: {AnimationMode: {EASE_OUT_QUAD: 3}, Actor},
        St: {Adjustment},
        MessageTray: {Source, Notification},
        Gio: {
            _promisify() {},
            Settings: class {
                set_boolean(name, value) {
                    settings.set(name, value);
                    keyboard.keyboardActor = keyboardActor;
                }
            },
            FileCreateFlags: {NONE: 0},
            File: {new_for_path: path => ({replace: () => ({write: () => files.set(path, 'fake frame'), close() {}})})},
        },
        Shell: {Screenshot: class {
            async screenshot(_cursor, stream) {
                const carding = [...view._notificationSourceToGroup.values()].some(g =>
                    [...g._notificationToMessage.values()].some(m => m._bodyBin.transitions.size));
                if (broken === 'frame' && carding) {
                    broken = null;
                    throw new Error('fake frame boom');
                }
                await sleep(700);
                stream.write();
            }
        }},
        Config: {PACKAGE_VERSION: '51.fake'},
        Main: {
            messageTray: tray,
            keyboard,
            layoutManager: {primaryIndex: 0},
            panel: {statusArea: {dateMenu: {
                menu: {get isOpen() { return menuOpen; }, open() { menuOpen = true; }, close() { menuOpen = false; }},
                _messageList: {_messageView: view},
            }}},
            overview: {visible: true, animationInProgress: false, hide() { this.visible = false; }},
        },
        Scripting: {sleep, disableHelperAutoExit: async () => {}},
        global: {stage: {connect: (_name, callback) => void queueMicrotask(callback), disconnect() {}, queue_redraw() {}}},
        print: line => lines.push(line),
        printerr() {},
    };
    const run = new Function(...Object.keys(fakes), `"use strict";\n${source}\nreturn run;`)(...Object.values(fakes));
    return {run, files, lines, keys, saved: () => JSON.parse(files.get('/out/message-motion.json'))};
}

const values = (family, actor, value) => family.samples.map(s => value(s.actors[actor]));
const ends = list => [list[0], list.at(-1)];
const tests = {
    async 'every family is sampled from its start to its end'() {
        const fake = load();
        await fake.run();
        const {families, error} = fake.saved();
        assert.equal(error, undefined);
        assert(fake.lines.includes('GREF message motion done'));
        assert.deepEqual(Object.keys(families), FAMILIES);
        const [add, remove, expand, collapse, open, close] = FAMILIES.map(name => families[name]);
        assert.deepEqual(add.samples.map(s => s.t_ms), [0, 25, 50, 75, 100]);
        assert.deepEqual(values(add, 'item', a => a.scale[0]), [0, 0.25, 0.5, 0.75, 1]);
        assert.deepEqual(values(remove, 'item', a => a.scale[1]), [1, 0.75, 0.5, 0.25, 0]);
        assert.deepEqual(values(remove, 'message', a => a.scale[1]), [1, 0.75, 0.5, 0.25, 0]);
        assert.deepEqual(expand.samples.map(s => s.t_ms), [0, 50, 100, 150, 200]);
        assert.deepEqual(values(expand, 'card', a => a.size[1]), [70, 87.5, 105, 122.5, 140]);
        assert.deepEqual(values(expand, 'button', a => a.rotation), [0, 45, 90, 135, 180]);
        assert.deepEqual(values(collapse, 'action', a => a.scale[1]), [1, 0.75, 0.5, 0.25, 0]);
        assert.deepEqual(open.samples.map(s => s.t_ms), [0, 50, 75, 100, 150]);
        assert.deepEqual(ends(values(open, 'popup', a => a.opacity)), [0, 255]);
        assert.deepEqual(ends(values(open, 'popup', a => a.translation[1])), [6, 0]);
        assert.deepEqual(ends(values(close, 'popup', a => a.opacity)), [255, 0]);
        assert.deepEqual(expand.transitions.map(t => [t.actor, t.property, t.duration_ms]),
            [['body', EXPANSION, 200], ['action', 'scale-y', 200], ['button', 'rotation-angle-z', 200]]);
        assert.deepEqual(open.transitions.map(t => t.property),
            ['opacity', 'translation-y', 'scale-x', 'scale-y']);
        // The shown layer's key opened the popup, and it is closed again.
        assert.equal(fake.keys[0]._menu, null);
        assert.equal(fake.keys[1]._menu.actor.mapped, false);

        mkdirSync(OUT, {recursive: true});
        for (const [path, text] of fake.files)
            writeFileSync(path.replace(/^\/out/, OUT), text);
    },
    async 'a list that does not zoom fails that family only'() {
        const fake = load({broken: 'add'});
        await assert.rejects(fake.run(), /timed out waiting for GNOME to start the transition; it started none/);
        const {stage, families} = fake.saved();
        assert.equal(stage, 'message-add');
        for (const name of FAMILIES.slice(2))
            assert.equal(families[name].samples.length, 5, name);
        assert(!fake.lines.includes('GREF message motion done'));
    },
    async 'a keyboard without extended keys fails its families only'() {
        const fake = load({broken: 'keyboard'});
        await assert.rejects(fake.run(), /timed out waiting for a key with extended keys/);
        const {stage, families} = fake.saved();
        assert.equal(stage, 'key-popup-open');
        assert.equal(families['card-collapse'].samples.length, 5);
    },
    async 'a failed frame does not stop the families after it'() {
        const fake = load({broken: 'frame'});
        await assert.rejects(fake.run(), /fake frame boom/);
        const {stage, families} = fake.saved();
        assert.equal(stage, 'card-expand');
        for (const name of FAMILIES.slice(3))
            assert.equal(families[name].samples.length, 5, name);
    },
};
let failed = 0;
for (const [name, test] of Object.entries(tests)) {
    try {
        await test();
    } catch (error) {
        failed++;
        console.error(`FAIL message-motion.js: ${name}\n${error.stack}`);
    }
}
process.exitCode = failed ? 1 : 0;
