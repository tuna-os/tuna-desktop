#!/usr/bin/env bash
set -eu

ROOT="$(cd -- "$(dirname -- "$0")/../.." && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

cat >"$TMP/podman" <<'STUB'
#!/usr/bin/env bash
set -eu
case "$1" in
    build) exit 0 ;;
    image) printf 'sha256:fake-image\n'; exit 0 ;;
    run)
        case " $* " in
            *" rpm -q "*)
                printf '%s\n' "$*" >"$TUNA_GREF_TEST_DIR/rpm-query"
                printf 'fake packages\n'
                exit 0
                ;;
            *"/gref/run.sh"*)
                state="${TUNA_GREF_TEST_DIR}/attempts"
                attempt=1
                if [ -f "$state" ]; then
                    attempt=$(( $(cat "$state") + 1 ))
                fi
                printf '%s\n' "$attempt" >"$state"
                printf 'fake GNOME diagnostic from attempt %s\n' "$attempt"
                if [ "$TUNA_GREF_TEST_MODE" = success ]; then
                    printf 'GREF workspace motion done\n'
                    exit 0
                fi
                if [ "$TUNA_GREF_TEST_MODE" = close-dialog ]; then
                    printf 'script %s\nGREF close dialog done\n' "$(printf '%s\n' "$@" | grep '^GREF_SCRIPT=')"
                    exit 0
                fi
                if [ "$TUNA_GREF_TEST_MODE" = keyring-prompt ]; then
                    printf 'script %s\nGREF keyring prompt done\n' "$(printf '%s\n' "$@" | grep '^GREF_SCRIPT=')"
                    exit 0
                fi
                if [ "$TUNA_GREF_TEST_MODE" = keyring-prompt-empty ]; then
                    printf 'GREF keyring prompt error: 25-keyring-unlock.png is empty\n'
                    exit 1
                fi
                if [ "$TUNA_GREF_TEST_MODE" = notifications ]; then
                    printf 'script %s\nGREF notifications done\n' "$(printf '%s\n' "$@" | grep '^GREF_SCRIPT=')"
                    exit 0
                fi
                if [ "$TUNA_GREF_TEST_MODE" = settings-scenes ]; then
                    printf 'script %s\nGREF settings scenes done\n' "$(printf '%s\n' "$@" | grep '^GREF_SCRIPT=')"
                    exit 0
                fi
                if [ "$TUNA_GREF_TEST_MODE" = workspace-swipe ]; then
                    printf 'script %s\nGREF workspace swipe done\n' "$(printf '%s\n' "$@" | grep '^GREF_SCRIPT=')"
                    exit 0
                fi
                if [ "$TUNA_GREF_TEST_MODE" = pointer-a11y ]; then
                    printf 'script %s\nGREF pointer a11y done\n' "$(printf '%s\n' "$@" | grep '^GREF_SCRIPT=')"
                    exit 0
                fi
                if [ "$TUNA_GREF_TEST_MODE" = ibus-candidates ]; then
                    printf 'script %s\nGREF ibus candidates done\n' "$(printf '%s\n' "$@" | grep '^GREF_SCRIPT=')"
                    exit 0
                fi
                if [[ "$TUNA_GREF_TEST_MODE" = ibus-shutdown-* ]]; then
                    for arg in "$@"; do
                        case "$arg" in *:/out:Z) json="${arg%:/out:Z}/ibus-candidates.json" ;; esac
                    done
                    case "$TUNA_GREF_TEST_MODE" in
                        *-good) printf '{"gnome_shell":"fake"}\n' >"$json" ;;
                        *-error) printf '{"stage":"popup","error":"fake no popup"}\n' >"$json" ;;
                    esac
                    printf 'GREF ibus candidates done\n'
                    printf 'gnome-shell session exit status: 139 (124 means timeout)\n'
                    exit 139
                fi
                # Shutdown failures, as run.sh reports them: a-b-c is record
                # a (good, none, error or broken), marker b (done or stall)
                # and the attempt c that has them (the others only stall).
                if [[ "$TUNA_GREF_TEST_MODE" = shutdown-* ]]; then
                    IFS=- read -r _ record marker on <<<"$TUNA_GREF_TEST_MODE"
                    if [ "$attempt" = "$on" ]; then
                        for arg in "$@"; do
                            case "$arg" in *:/out:Z) json="${arg%:/out:Z}/pointer-a11y.json" ;; esac
                        done
                        case "$record" in
                            good) printf '{"gnome_shell":"fake"}\n' >"$json" ;;
                            error) printf '{"stage":"chooser","error":"fake boom"}\n' >"$json" ;;
                            broken) printf '{"gnome_shell":\n' >"$json" ;;
                        esac
                        [ "$marker" != done ] || printf 'GREF pointer a11y done\n'
                        printf 'gnome-shell session exit status: 139 (124 means timeout)\n'
                        exit 139
                    fi
                    printf 'gnome-shell session exit status: 124 (124 means timeout)\n'
                    exit 124
                fi
                if [ "$TUNA_GREF_TEST_MODE" = motion-shutdown ]; then
                    printf 'GREF workspace motion done\n'
                    printf 'gnome-shell session exit status: 139 (124 means timeout)\n'
                    exit 139
                fi
                if [ "$TUNA_GREF_TEST_MODE" = swipe-error ]; then
                    printf 'GREF overview showing stage=drag-next stack=show@overview.js:501 <- fake_caller@fake.js:7\n'
                    # Only the failure summary can still show the line above.
                    for _ in $(seq 200); do printf 'fake D-Bus noise\n'; done
                    for arg in "$@"; do
                        case "$arg" in
                            *:/out:Z) printf '{"stage":"drag-next","error":"fake swipe boom"}\n' >"${arg%:/out:Z}/workspace-swipe.json" ;;
                        esac
                    done
                    exit 1
                fi
                if [ "$TUNA_GREF_TEST_MODE" = swipe-motion ]; then
                    printf 'script %s\nGREF swipe motion done\n' "$(printf '%s\n' "$@" | grep '^GREF_SCRIPT=')"
                    exit 0
                fi
                if [ "$TUNA_GREF_TEST_MODE" = swipe-motion-error ]; then
                    for arg in "$@"; do
                        case "$arg" in
                            *:/out:Z) printf '{"stage":"overview-flick","error":"fake tracker boom"}\n' >"${arg%:/out:Z}/swipe-motion.json" ;;
                        esac
                    done
                    exit 1
                fi
                if [ "$TUNA_GREF_TEST_MODE" = desktop-motion ]; then
                    printf 'script %s\nGREF desktop motion done\n' "$(printf '%s\n' "$@" | grep '^GREF_SCRIPT=')"
                    exit 0
                fi
                if [ "$TUNA_GREF_TEST_MODE" = desktop-motion-error ]; then
                    for arg in "$@"; do
                        case "$arg" in
                            *:/out:Z) printf '{"stage":"ripples","error":"fake corner boom"}\n' >"${arg%:/out:Z}/desktop-motion.json" ;;
                        esac
                    done
                    exit 1
                fi
                if [ "$TUNA_GREF_TEST_MODE" = transient-motion ]; then
                    printf 'script %s\nGREF transient motion done\n' "$(printf '%s\n' "$@" | grep '^GREF_SCRIPT=')"
                    exit 0
                fi
                if [ "$TUNA_GREF_TEST_MODE" = transient-motion-error ]; then
                    for arg in "$@"; do
                        case "$arg" in
                            *:/out:Z) printf '{"stage":"osd-show","error":"fake osd boom"}\n' >"${arg%:/out:Z}/transient-motion.json" ;;
                        esac
                    done
                    exit 1
                fi
                if [ "$TUNA_GREF_TEST_MODE" = popup-motion ]; then
                    printf 'script %s\nGREF popup motion done\n' "$(printf '%s\n' "$@" | grep '^GREF_SCRIPT=')"
                    exit 0
                fi
                if [ "$TUNA_GREF_TEST_MODE" = popup-motion-error ]; then
                    for arg in "$@"; do
                        case "$arg" in
                            *:/out:Z) printf '{"stage":"switcher-popup-out","error":"fake switcher boom"}\n' >"${arg%:/out:Z}/popup-motion.json" ;;
                        esac
                    done
                    exit 1
                fi
                if [ "$TUNA_GREF_TEST_MODE" = message-motion ]; then
                    printf 'script %s\nGREF message motion done\n' "$(printf '%s\n' "$@" | grep '^GREF_SCRIPT=')"
                    exit 0
                fi
                if [ "$TUNA_GREF_TEST_MODE" = message-motion-error ]; then
                    for arg in "$@"; do
                        case "$arg" in
                            *:/out:Z) printf '{"stage":"card-expand","error":"fake card boom"}\n' >"${arg%:/out:Z}/message-motion.json" ;;
                        esac
                    done
                    exit 1
                fi
                if [ "$TUNA_GREF_TEST_MODE" = shield-motion ]; then
                    printf 'script %s\nGREF shield motion done\n' "$(printf '%s\n' "$@" | grep '^GREF_SCRIPT=')"
                    exit 0
                fi
                if [ "$TUNA_GREF_TEST_MODE" = shield-motion-error ]; then
                    for arg in "$@"; do
                        case "$arg" in
                            *:/out:Z) printf '{"stage":"curtain-lift","error":"fake shield boom"}\n' >"${arg%:/out:Z}/shield-motion.json" ;;
                        esac
                    done
                    exit 1
                fi
                if [ "$TUNA_GREF_TEST_MODE" = overview-transitions ]; then
                    printf 'script %s\nGREF overview transitions done\n' "$(printf '%s\n' "$@" | grep '^GREF_SCRIPT=')"
                    exit 0
                fi
                if [ "$TUNA_GREF_TEST_MODE" = overview-transitions-error ]; then
                    for arg in "$@"; do
                        case "$arg" in
                            *:/out:Z) printf '{"stage":"search-show","error":"fake search boom"}\n' >"${arg%:/out:Z}/overview-transitions.json" ;;
                        esac
                    done
                    exit 1
                fi
                if [ "$TUNA_GREF_TEST_MODE" = overview-thumbnails ]; then
                    printf 'script %s\nGREF overview thumbnails done\n' "$(printf '%s\n' "$@" | grep '^GREF_SCRIPT=')"
                    exit 0
                fi
                if [ "$TUNA_GREF_TEST_MODE" = overview-thumbnails-error ]; then
                    for arg in "$@"; do
                        case "$arg" in
                            *:/out:Z) printf '{"stage":"thumbnail-add","error":"fake thumbnail boom"}\n' >"${arg%:/out:Z}/overview-thumbnails.json" ;;
                        esac
                    done
                    exit 1
                fi
                if [ "$TUNA_GREF_TEST_MODE" = overview-drag ]; then
                    printf 'script %s\nGREF overview drag done\n' "$(printf '%s\n' "$@" | grep '^GREF_SCRIPT=')"
                    exit 0
                fi
                if [ "$TUNA_GREF_TEST_MODE" = overview-drag-error ]; then
                    for arg in "$@"; do
                        case "$arg" in
                            *:/out:Z) printf '{"stage":"drag-begin","error":"fake drag boom"}\n' >"${arg%:/out:Z}/overview-drag.json" ;;
                        esac
                    done
                    exit 1
                fi
                if [ "$TUNA_GREF_TEST_MODE" = overview-dash ]; then
                    printf 'script %s\nGREF overview dash done\n' "$(printf '%s\n' "$@" | grep '^GREF_SCRIPT=')"
                    exit 0
                fi
                if [ "$TUNA_GREF_TEST_MODE" = overview-dash-error ]; then
                    for arg in "$@"; do
                        case "$arg" in
                            *:/out:Z) printf '{"stage":"dash-add","error":"fake dash boom"}\n' >"${arg%:/out:Z}/overview-dash.json" ;;
                        esac
                    done
                    exit 1
                fi
                if [ "$TUNA_GREF_TEST_MODE" = overview-hover-panel ]; then
                    printf 'script %s\nGREF overview hover panel done\n' "$(printf '%s\n' "$@" | grep '^GREF_SCRIPT=')"
                    exit 0
                fi
                if [ "$TUNA_GREF_TEST_MODE" = overview-hover-panel-error ]; then
                    for arg in "$@"; do
                        case "$arg" in
                            *:/out:Z) printf '{"stage":"hover-leave","error":"fake hover boom"}\n' >"${arg%:/out:Z}/overview-hover-panel.json" ;;
                        esac
                    done
                    exit 1
                fi
                if [ "$TUNA_GREF_TEST_MODE" = close-dialog-missing ]; then
                    printf 'GREF close dialog error: fake no dialog\n'
                    exit 0
                fi
                if [[ "$TUNA_GREF_TEST_MODE" = orca-* ]]; then
                    for arg in "$@"; do
                        case "$arg" in
                            *:/out:Z) cp "$TUNA_GREF_TEST_DIR/spoken.fixture" "${arg%:/out:Z}/spoken.log" ;;
                        esac
                    done
                    printf 'GREF orca step overview overview.visible=false\nGREF orca done\n'
                    exit 0
                fi
                if [ "$TUNA_GREF_TEST_MODE" = fail-twice ]; then
                    exit 1
                fi
                if [ "$TUNA_GREF_TEST_MODE" = js-error ]; then
                    printf 'GREF workspace stage switch\nJS ERROR: fake crash\nfake D-Bus noise\n'
                    exit 0
                fi
                if [ "$TUNA_GREF_TEST_MODE" = sampler-error ]; then
                    printf 'GREF workspace error: fake boom\n'
                    # The sampler's record, in the directory mounted at /out.
                    for arg in "$@"; do
                        case "$arg" in
                            *:/out:Z)
                                printf '{"stage":"switch","error":"fake boom\\n100%% broken"}\n' \
                                    >"${arg%:/out:Z}/workspace-motion.json"
                                ;;
                        esac
                    done
                    # Noise that pushes the cause out of the log tail.
                    for _ in $(seq 200); do printf 'fake D-Bus noise\n'; done
                    exit 1
                fi
                exit 0
                ;;
        esac
        ;;
esac
printf 'unexpected podman invocation: %s\n' "$*" >&2
exit 2
STUB
chmod +x "$TMP/podman"

# Usage: check_failure_log MODE EXPECTED_TAIL [CAPTURE_OPTION]
check_failure_log() {
    mode="$1"
    expected_tail="$2"
    option="${3:---workspace-motion}"
    out="$TMP/out-$mode"
    mkdir -p "$out"
    mkdir -p "$TMP/$mode"

    if TUNA_GREF_TEST_MODE="$mode" TUNA_GREF_TEST_DIR="$TMP/$mode" \
        PODMAN="$TMP/podman" "$ROOT/scripts/tuna-gnome-reference" \
            "$option" --out "$out" >"$TMP/$mode.stdout" 2>"$TMP/$mode.stderr"; then
        echo "expected $mode capture to fail" >&2
        exit 1
    fi

    grep -Fq '::group::gnome-shell.log tail' "$TMP/$mode.stderr"
    grep -Fq "$expected_tail" "$TMP/$mode.stderr"
    grep -Fq '::endgroup::' "$TMP/$mode.stderr"
}

# The failure shows as exactly one GitHub annotation, on one line.
check_annotation() {
    mode="$1"
    expected="::error title=GNOME 51 reference capture::$2"
    got="$(grep '^::error ' "$TMP/$mode.stderr" || true)"
    if [ "$got" != "$expected" ]; then
        printf '%s: expected annotation:\n%s\ngot:\n%s\n' "$mode" "$expected" "$got" >&2
        exit 1
    fi
}

check_failure_log fail-twice 'fake GNOME diagnostic from attempt 2'
grep -Fq 'fake GNOME diagnostic from attempt 1' "$TMP/out-fail-twice/gnome-shell.1.log"
check_annotation fail-twice 'workspace-motion.js stage=unknown: no GREF line'
check_failure_log missing-done 'fake GNOME diagnostic from attempt 1'
check_annotation missing-done 'workspace-motion.js stage=unknown: no GREF line'
check_failure_log js-error 'fake GNOME diagnostic from attempt 1'
check_annotation js-error 'workspace-motion.js stage=unknown: JS ERROR: fake crash'
check_failure_log sampler-error 'fake D-Bus noise'
check_annotation sampler-error 'workspace-motion.js stage=switch: fake boom 100%25 broken'
for log in gnome-shell.1.log gnome-shell.log; do
    grep -A 1 -F -- "----- errors in $log -----" "$TMP/sampler-error.stderr" |
        grep -Fxq 'GREF workspace error: fake boom'
done

mkdir -p "$TMP/success" "$TMP/out-success"
TUNA_GREF_TEST_MODE=success TUNA_GREF_TEST_DIR="$TMP/success" \
    PODMAN="$TMP/podman" "$ROOT/scripts/tuna-gnome-reference" \
        --workspace-motion --out "$TMP/out-success" >"$TMP/success.stdout" 2>"$TMP/success.stderr"
grep -Fq 'GREF workspace motion done' "$TMP/out-success/gnome-shell.log"
grep -Fq 'GREF workspace motion done' "$TMP/out-success/gnome-shell.1.log"
grep -Fq '0 GNOME 51 frames' "$TMP/success.stdout"
if grep -q '^::error ' "$TMP/success.stderr"; then
    echo 'a successful capture must not be annotated as an error' >&2
    exit 1
fi

# --workspace-swipe runs its own script, needs its own marker and reports the
# stage and error of its own record.
mkdir -p "$TMP/workspace-swipe"
TUNA_GREF_TEST_MODE=workspace-swipe TUNA_GREF_TEST_DIR="$TMP/workspace-swipe" \
    PODMAN="$TMP/podman" "$ROOT/scripts/tuna-gnome-reference" \
        --workspace-swipe --out "$TMP/out-workspace-swipe" >"$TMP/workspace-swipe.stdout" 2>"$TMP/workspace-swipe.stderr"
grep -Fxq 'script GREF_SCRIPT=workspace-swipe.js' "$TMP/out-workspace-swipe/gnome-shell.log"
check_failure_log success 'GREF workspace motion done' --workspace-swipe
grep -Fq "capture incomplete (no 'GREF workspace swipe done')" "$TMP/success.stderr"
check_failure_log swipe-error 'workspace-swipe.json: stage=drag-next error=fake swipe boom' --workspace-swipe
check_annotation swipe-error 'workspace-swipe.js stage=drag-next: fake swipe boom'
# What opened the overview reaches the summary, on the line that says it opened.
grep -Fxq 'GREF overview showing stage=drag-next stack=show@overview.js:501 <- fake_caller@fake.js:7' \
    "$TMP/swipe-error.stderr"
# The container plays motion only for scripts run.sh lists.
[ "$(grep -c 'workspace-swipe\.js' "$ROOT/tests/gnome-reference/run.sh")" = 2 ]

# workspace-swipe.js itself, run against a fake GNOME: its imports become
# arguments and sleeping advances the fake overview. Only the swipe is stubbed.
cat >"$TMP/workspace-swipe-tests.mjs" <<'NODE'
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';

const source = readFileSync(process.argv[2], 'utf8')
    .replace(/^import .*;$/gm, '').replace(/^export /gm, '');

// overview: the state GNOME starts in, and how many hide() calls it ignores.
// stubs: functions of the script to replace.
function load({overview: initial = {}, stubs = {}} = {}) {
    const events = [], stderr = [], windows = [], handlers = new Map();
    let active = 1, saved = null, stepsLeft = 0, nextHandler = 1;
    const emit = name => [...handlers.values()].filter(h => h.name === name).forEach(h => h.callback());
    const overview = {
        visible: false, visibleTarget: false, animationInProgress: false, ignoredHides: 0, ...initial,
        hide() {
            events.push(this.animationInProgress ? 'hide-while-animating' : 'hide');
            if (this.ignoredHides-- > 0 || !this.visibleTarget || this.animationInProgress)
                return;
            this.visibleTarget = false;
            this.animationInProgress = true;
            stepsLeft = 3;
        },
        show() {
            this.visible = this.visibleTarget = this.animationInProgress = true;
            stepsLeft = 3;
            emit('showing');
        },
        connect(name, callback) {
            handlers.set(nextHandler, {name, callback});
            return nextHandler++;
        },
        disconnect: id => assert(handlers.delete(id), `handler ${id} is not connected`),
    };
    if (overview.animationInProgress)
        stepsLeft = 3;
    const sleep = async () => {
        if (stepsLeft > 0 && --stepsLeft === 0) {
            overview.animationInProgress = false;
            if (!overview.visibleTarget) {
                overview.visible = false;
                emit('hidden');
            }
        }
    };
    const workspace = index => ({index: () => index, activate: () => (active = index)});
    const device = type => {
        events.push(type);
        return {notify_absolute_motion: (_time, x, y) => events.push(`pointer ${x},${y}`)};
    };
    const fakes = {
        Clutter: {
            AnimationMode: {},
            InputDeviceType: {KEYBOARD_DEVICE: 'keyboard', POINTER_DEVICE: 'pointer'},
        },
        Gio: {
            _promisify() {},
            SubprocessFlags: {NONE: 0},
            SubprocessLauncher: class {
                setenv() {}
                spawnv() {
                    events.push('client');
                    const window = {
                        workspace: 0,
                        get_title: () => 'Lifecycle',
                        get_workspace: () => workspace(window.workspace),
                        change_workspace_by_index: index => (window.workspace = index),
                    };
                    windows.push(window);
                    return {get_if_exited: () => false, force_exit: () => events.push('client-exit')};
                }
            },
            Settings: class {
                set_boolean(key, value) { events.push(`${key}=${value}`); }
                get_boolean() { return true; }
            },
        },
        GLib: {
            getenv: () => null,
            get_tmp_dir: () => '/fake',
            get_monotonic_time: () => 0,
            file_set_contents: (path, text) => {
                if (path.endsWith('/workspace-swipe.json'))
                    saved = JSON.parse(text);
            },
        },
        Shell: {Screenshot: class {}},
        Config: {PACKAGE_VERSION: 'fake'},
        Main: {overview},
        Scripting: {sleep, disableHelperAutoExit: async () => {}},
        global: {
            get_current_time: () => 0,
            get_window_actors: () => windows.map(w => ({meta_window: w})),
            workspace_manager: {
                n_workspaces: 3,
                get_active_workspace_index: () => active,
                get_workspace_by_index: workspace,
            },
            stage: {context: {get_backend: () => ({get_default_seat: () => ({create_virtual_device: device})})}},
        },
        print: line => events.push(line),
        printerr: line => stderr.push(line),
        stubs,
    };
    const replaced = Object.keys(stubs).map(name => `${name} = stubs.${name};`).join('\n');
    const script = new Function(...Object.keys(fakes),
        `"use strict";\n${source}\n${replaced}\nreturn {run, closeOverview, startOnFirstWorkspace};`)(...Object.values(fakes));
    return {script, overview, events, stderr, handlers, active: () => active, saved: () => saved,
        hides: () => events.filter(e => e.startsWith('hide'))};
}

const OPEN = {visible: true, visibleTarget: true};
const tests = {
    async 'a closed overview is left alone'() {
        const fake = load();
        await fake.script.closeOverview('here');
        assert.deepEqual(fake.hides(), []);
    },
    async 'hide() waits for a running animation, and for its own'() {
        const fake = load({overview: {...OPEN, animationInProgress: true}});
        await fake.script.closeOverview('here');
        assert.deepEqual(fake.hides(), ['hide']);
        assert.equal(fake.overview.visible, false);
        assert.equal(fake.overview.animationInProgress, false);
    },
    async 'hide() is retried until the overview closes'() {
        const fake = load({overview: {...OPEN, ignoredHides: 2}});
        await fake.script.closeOverview('here');
        assert.deepEqual(fake.hides(), ['hide', 'hide', 'hide']);
        assert.equal(fake.overview.visible, false);
    },
    async 'an overview that stays open fails after three tries'() {
        const fake = load({overview: {...OPEN, ignoredHides: Infinity}});
        await assert.rejects(fake.script.closeOverview('here'), {message: 'here: the overview did not close ' +
            '(overview_visible=true visibleTarget=true animationInProgress=false)'});
        assert.equal(fake.hides().length, 3);
    },
    async 'no swipe starts over an open overview, whatever closeOverview says'() {
        const fake = load({stubs: {closeOverview: async () => {}}});
        await fake.script.run().catch(() => {});
        fake.overview.show();
        await assert.rejects(fake.script.startOnFirstWorkspace('here'), /the overview is open/);
    },
    async 'run() closes the overview at startup and again before each swipe'() {
        const swipes = [];
        const fake = load({overview: OPEN, stubs: {
            recordSwipe: async ({name}) => {
                assert.equal(fake.overview.visible, false, `${name}: overview open`);
                assert.equal(fake.active(), 0, `${name}: not on the first workspace`);
                swipes.push(name);
                if (name === 'drag-next')
                    (function fakeOpener() { fake.overview.show(); })();
                return {name};
            },
        }});
        await fake.script.run();
        assert.deepEqual(swipes, ['drag-next', 'drag-back', 'flick-next']);
        assert.deepEqual(fake.saved().swipes.map(s => s.name), swipes);
        assert.equal(fake.saved().error, undefined);
        assert.equal(fake.hides().length, 2);
        assert(fake.events.includes('GREF workspace swipe done'));

        // Anything the settings and devices set off precedes the first close.
        assert.deepEqual(fake.events.filter(e => !e.startsWith('GREF')).slice(0, 5),
            ['enable-hot-corners=false', 'keyboard', 'pointer', 'pointer 640,400', 'hide']);
        assert(fake.events.indexOf('hide') < fake.events.indexOf('client'));

        const showing = fake.stderr.filter(l => l.startsWith('GREF overview showing '));
        assert.equal(showing.length, 1);
        assert.match(showing[0], /^GREF overview showing stage=drag-next stack=.* <- .*fakeOpener/);
        assert(!showing[0].includes('\n'));
        assert.deepEqual(fake.stderr.filter(l => l.startsWith('GREF overview hidden ')),
            ['GREF overview hidden stage=fixture', 'GREF overview hidden stage=drag-back']);
        const fixtures = fake.stderr.filter(l => l.startsWith('GREF workspace swipe fixture: '));
        assert.deepEqual(fixtures.map(l => l.match(/ at=(\S+)/)[1]),
            ['first-close', 'client-0', 'client-1', 'second-moved', ...swipes]);
        assert(fixtures[3].endsWith(' active=1 n_workspaces=3 window_workspaces=0,1 ' +
            'overview_visible=false visibleTarget=false animationInProgress=false'), fixtures[3]);
        // The line is printed before the overview is closed again.
        assert.match(fixtures[5], / overview_visible=true /);
        assert.equal(fake.handlers.size, 0);
    },
    async 'run() records the failure when the overview does not close'() {
        const fake = load({overview: {...OPEN, ignoredHides: Infinity}, stubs: {
            recordSwipe: () => assert.fail('swiped over an open overview'),
        }});
        await assert.rejects(fake.script.run(), /^Error: fixture: the overview did not close /);
        assert.equal(fake.saved().stage, 'fixture');
        assert.match(fake.saved().error, /^fixture: the overview did not close /);
        assert(!fake.events.includes('GREF workspace swipe done'));
        assert.equal(fake.handlers.size, 0);
    },
};
let failed = 0;
for (const [name, test] of Object.entries(tests)) {
    try {
        await test();
    } catch (error) {
        failed++;
        console.error(`FAIL workspace-swipe.js: ${name}\n${error.stack}`);
    }
}
process.exitCode = failed ? 1 : 0;
NODE
node "$TMP/workspace-swipe-tests.mjs" "$ROOT/tests/gnome-reference/workspace-swipe.js"

# --swipe-motion likewise.
mkdir -p "$TMP/swipe-motion"
TUNA_GREF_TEST_MODE=swipe-motion TUNA_GREF_TEST_DIR="$TMP/swipe-motion" \
    PODMAN="$TMP/podman" "$ROOT/scripts/tuna-gnome-reference" \
        --swipe-motion --out "$TMP/out-swipe-motion" >"$TMP/swipe-motion.stdout" 2>"$TMP/swipe-motion.stderr"
grep -Fxq 'script GREF_SCRIPT=swipe-motion.js' "$TMP/out-swipe-motion/gnome-shell.log"
check_failure_log workspace-swipe 'GREF workspace swipe done' --swipe-motion
grep -Fq "capture incomplete (no 'GREF swipe motion done')" "$TMP/workspace-swipe.stderr"
check_failure_log swipe-motion-error 'swipe-motion.json: stage=overview-flick error=fake tracker boom' --swipe-motion
check_annotation swipe-motion-error 'swipe-motion.js stage=overview-flick: fake tracker boom'
[ "$(grep -c 'swipe-motion\.js' "$ROOT/tests/gnome-reference/run.sh")" = 2 ]

# --desktop-motion likewise.
mkdir -p "$TMP/desktop-motion"
TUNA_GREF_TEST_MODE=desktop-motion TUNA_GREF_TEST_DIR="$TMP/desktop-motion" \
    PODMAN="$TMP/podman" "$ROOT/scripts/tuna-gnome-reference" \
        --desktop-motion --out "$TMP/out-desktop-motion" >"$TMP/desktop-motion.stdout" 2>"$TMP/desktop-motion.stderr"
grep -Fxq 'script GREF_SCRIPT=desktop-motion.js' "$TMP/out-desktop-motion/gnome-shell.log"
check_failure_log swipe-motion 'GREF swipe motion done' --desktop-motion
grep -Fq "capture incomplete (no 'GREF desktop motion done')" "$TMP/swipe-motion.stderr"
check_failure_log desktop-motion-error 'desktop-motion.json: stage=ripples error=fake corner boom' --desktop-motion
check_annotation desktop-motion-error 'desktop-motion.js stage=ripples: fake corner boom'
# Two lists of motion scripts, and the step that removes the portal backend.
[ "$(grep -c 'desktop-motion\.js' "$ROOT/tests/gnome-reference/run.sh")" = 3 ]
# desktop-motion.js itself against a fake GNOME, and what it records through
# the distiller: the two agree on the families, times and fields.
node "$ROOT/scripts/lib/tuna-desktop-motion-tests.mjs" "$TMP/fake-desktop-motion"
printf 'image synthetic\n' >"$TMP/fake-desktop-motion/image.txt"
python3 "$ROOT/scripts/tuna-desktop-motion-reference" --capture "$TMP/fake-desktop-motion" \
    --out "$TMP/fake-desktop-motion-reference.json" >/dev/null

# --transient-motion likewise.
mkdir -p "$TMP/transient-motion"
TUNA_GREF_TEST_MODE=transient-motion TUNA_GREF_TEST_DIR="$TMP/transient-motion" \
    PODMAN="$TMP/podman" "$ROOT/scripts/tuna-gnome-reference" \
        --transient-motion --out "$TMP/out-transient-motion" >"$TMP/transient-motion.stdout" 2>"$TMP/transient-motion.stderr"
grep -Fxq 'script GREF_SCRIPT=transient-motion.js' "$TMP/out-transient-motion/gnome-shell.log"
check_failure_log desktop-motion 'GREF desktop motion done' --transient-motion
grep -Fq "capture incomplete (no 'GREF transient motion done')" "$TMP/desktop-motion.stderr"
check_failure_log transient-motion-error 'transient-motion.json: stage=osd-show error=fake osd boom' --transient-motion
check_annotation transient-motion-error 'transient-motion.js stage=osd-show: fake osd boom'
[ "$(grep -c 'transient-motion\.js' "$ROOT/tests/gnome-reference/run.sh")" = 3 ]
node "$ROOT/scripts/lib/tuna-transient-motion-tests.mjs" "$TMP/fake-transient-motion"
printf 'image synthetic\n' >"$TMP/fake-transient-motion/image.txt"
python3 "$ROOT/scripts/tuna-transient-motion-reference" --capture "$TMP/fake-transient-motion" \
    --out "$TMP/fake-transient-motion-reference.json" >/dev/null

# --popup-motion likewise.
mkdir -p "$TMP/popup-motion"
TUNA_GREF_TEST_MODE=popup-motion TUNA_GREF_TEST_DIR="$TMP/popup-motion" \
    PODMAN="$TMP/podman" "$ROOT/scripts/tuna-gnome-reference" \
        --popup-motion --out "$TMP/out-popup-motion" >"$TMP/popup-motion.stdout" 2>"$TMP/popup-motion.stderr"
grep -Fxq 'script GREF_SCRIPT=popup-motion.js' "$TMP/out-popup-motion/gnome-shell.log"
check_failure_log transient-motion 'GREF transient motion done' --popup-motion
grep -Fq "capture incomplete (no 'GREF popup motion done')" "$TMP/transient-motion.stderr"
check_failure_log popup-motion-error 'popup-motion.json: stage=switcher-popup-out error=fake switcher boom' --popup-motion
check_annotation popup-motion-error 'popup-motion.js stage=switcher-popup-out: fake switcher boom'
[ "$(grep -c 'popup-motion\.js' "$ROOT/tests/gnome-reference/run.sh")" = 2 ]
node "$ROOT/scripts/lib/tuna-popup-motion-tests.mjs" "$TMP/fake-popup-motion"
printf 'image synthetic\n' >"$TMP/fake-popup-motion/image.txt"
python3 "$ROOT/scripts/tuna-popup-motion-reference" --capture "$TMP/fake-popup-motion" \
    --out "$TMP/fake-popup-motion-reference.json" >/dev/null

# --message-motion likewise.
mkdir -p "$TMP/message-motion"
TUNA_GREF_TEST_MODE=message-motion TUNA_GREF_TEST_DIR="$TMP/message-motion" \
    PODMAN="$TMP/podman" "$ROOT/scripts/tuna-gnome-reference" \
        --message-motion --out "$TMP/out-message-motion" >"$TMP/message-motion.stdout" 2>"$TMP/message-motion.stderr"
grep -Fxq 'script GREF_SCRIPT=message-motion.js' "$TMP/out-message-motion/gnome-shell.log"
check_failure_log transient-motion 'GREF transient motion done' --message-motion
grep -Fq "capture incomplete (no 'GREF message motion done')" "$TMP/transient-motion.stderr"
check_failure_log message-motion-error 'message-motion.json: stage=card-expand error=fake card boom' --message-motion
check_annotation message-motion-error 'message-motion.js stage=card-expand: fake card boom'
[ "$(grep -c 'message-motion\.js' "$ROOT/tests/gnome-reference/run.sh")" = 2 ]
node "$ROOT/scripts/lib/tuna-message-motion-tests.mjs" "$TMP/fake-message-motion"
printf 'image synthetic\n' >"$TMP/fake-message-motion/image.txt"
python3 "$ROOT/scripts/tuna-message-motion-reference" --capture "$TMP/fake-message-motion" \
    --out "$TMP/fake-message-motion-reference.json" >/dev/null

# --shield-motion likewise.
mkdir -p "$TMP/shield-motion"
TUNA_GREF_TEST_MODE=shield-motion TUNA_GREF_TEST_DIR="$TMP/shield-motion" \
    PODMAN="$TMP/podman" "$ROOT/scripts/tuna-gnome-reference" \
        --shield-motion --out "$TMP/out-shield-motion" >"$TMP/shield-motion.stdout" 2>"$TMP/shield-motion.stderr"
grep -Fxq 'script GREF_SCRIPT=shield-motion.js' "$TMP/out-shield-motion/gnome-shell.log"
check_failure_log transient-motion 'GREF transient motion done' --shield-motion
grep -Fq "capture incomplete (no 'GREF shield motion done')" "$TMP/transient-motion.stderr"
check_failure_log shield-motion-error 'shield-motion.json: stage=curtain-lift error=fake shield boom' --shield-motion
check_annotation shield-motion-error 'shield-motion.js stage=curtain-lift: fake shield boom'
# Two lists of motion scripts, and the step that removes the portal backend.
[ "$(grep -c 'shield-motion\.js' "$ROOT/tests/gnome-reference/run.sh")" = 3 ]
node "$ROOT/scripts/lib/tuna-shield-motion-tests.mjs" "$TMP/fake-shield-motion"
printf 'image synthetic\n' >"$TMP/fake-shield-motion/image.txt"
python3 "$ROOT/scripts/tuna-shield-motion-reference" --capture "$TMP/fake-shield-motion" \
    --out "$TMP/fake-shield-motion-reference.json" >/dev/null

# --help prints the whole header and none of the code below it.
"$ROOT/scripts/tuna-gnome-reference" --help >"$TMP/help"
grep -Fq -- '# --swipe-motion runs swipe-motion.js' "$TMP/help"
grep -Fq -- '# --desktop-motion runs desktop-motion.js' "$TMP/help"
grep -Fq -- '# --transient-motion runs transient-motion.js' "$TMP/help"
grep -Fq -- '# --popup-motion runs popup-motion.js' "$TMP/help"
grep -Fq -- '# --shield-motion runs shield-motion.js' "$TMP/help"
grep -Fq -- '# --message-motion runs message-motion.js' "$TMP/help"
[ "$(tail -n 1 "$TMP/help")" = '# PODMAN overrides the podman command (e.g. PODMAN="sudo -n podman").' ]
TUNA_PARITY_PRIVATE_BUS=1 "$ROOT/scripts/tuna-parity-capture" --help >"$TMP/capture-help"
grep -Fq -- '# --keyring-prompt-only writes just 25-keyring-unlock' "$TMP/capture-help"
[ "$(tail -n 1 "$TMP/capture-help")" = '# Compare with scripts/lib/tuna-parity-compare.py.' ]

# --overview-transitions likewise.
mkdir -p "$TMP/overview-transitions"
TUNA_GREF_TEST_MODE=overview-transitions TUNA_GREF_TEST_DIR="$TMP/overview-transitions" \
    PODMAN="$TMP/podman" "$ROOT/scripts/tuna-gnome-reference" \
        --overview-transitions --out "$TMP/out-overview-transitions" >"$TMP/overview-transitions.stdout"
grep -Fxq 'script GREF_SCRIPT=overview-transitions.js' "$TMP/out-overview-transitions/gnome-shell.log"
check_failure_log swipe-motion 'GREF swipe motion done' --overview-transitions
grep -Fq "capture incomplete (no 'GREF overview transitions done')" "$TMP/swipe-motion.stderr"
check_failure_log overview-transitions-error \
    'overview-transitions.json: stage=search-show error=fake search boom' --overview-transitions
check_annotation overview-transitions-error 'overview-transitions.js stage=search-show: fake search boom'
[ "$(grep -c 'overview-transitions\.js' "$ROOT/tests/gnome-reference/run.sh")" = 2 ]
grep -Fq -- '# --overview-transitions runs overview-transitions.js' "$TMP/help"

# overview-transitions.js itself, run against a fake GNOME whose transitions
# move only when seeked, or when the script sleeps without holding them. Its
# durations are made up. The record it saves must satisfy the distiller.
cat >"$TMP/overview-transitions-tests.mjs" <<'NODE'
import assert from 'node:assert/strict';
import {readFileSync, writeFileSync} from 'node:fs';

const source = readFileSync(process.argv[2], 'utf8')
    .replace(/^import .*;$/gm, '').replace(/^export /gm, '');
const out = process.argv[3];

// `searches` is how many searches find something before they stop doing so.
// `resizable` is whether a window takes the size it is moved to.
function load({searches = Infinity, resizable = true} = {}) {
    const stdout = [];
    const focused = [];
    let saved = null;
    class Transition {
        constructor(target, name, to, {duration, delay = 0, mode, onComplete}) {
            Object.assign(this, {target, name, to, duration, delay, mode, onComplete,
                from: target[name], elapsed: 0, paused: false});
        }
        pause() { this.paused = true; }
        get_duration() { return this.duration; }
        get_delay() { return this.delay; }
        get_progress_mode() { return this.mode; }
        advance(ms) {
            assert(this.paused && ms >= 0 && ms <= this.duration, `seeked to ${ms}`);
            this.elapsed = ms;
        }
        emit(signal, ms) {
            assert.deepEqual([signal, ms], ['new-frame', this.elapsed]);
            this.target[this.name] = this.from + (this.to - this.from) * ms / this.duration;
        }
        start() {
            assert.equal(this.elapsed, this.duration, `${this.name} released before its end`);
            this.finish();
        }
        finish() {
            this.target[this.name] = this.to;
            this.target.transitions.delete(this.name);
            this.onComplete?.();
        }
    }
    class Animatable {
        transitions = new Map();
        get_transition(name) { return this.transitions.get(name) ?? null; }
        animate(name, to, params) { this.transitions.set(name, new Transition(this, name, to, params)); }
    }
    class Actor extends Animatable {
        static $gtype = {name: 'FakeActor'};
        constructor(props = {}) {
            super();
            Object.assign(this, {visible: true, opacity: 255, children: [], ...props});
        }
        get_children() { return this.children; }
        has_style_class_name(name) { return this.style === name; }
        get_paint_opacity() { return this.opacity; }
        get_transformed_position() { return [1, 2]; }
        get_transformed_size() { return [3, 4]; }
        ease({opacity, ...params}) { this.animate('opacity', opacity, params); }
        ease_property() {}
    }
    class Adjustment extends Animatable {
        static $gtype = {name: 'FakeAdjustment'};
        value = 1;
        ease(value, params) { this.animate('value', value, params); }
    }
    const card = new Actor({style: 'workspace-background'});
    // The card shrinks as the overview moves up towards the app grid.
    card.get_transformed_size = () => [3 / controls._stateAdjustment.value, 4 / controls._stateAdjustment.value];
    const workspace = new Actor({children: [card]});
    const neighbourCard = new Actor({style: 'workspace-background'});
    // It moves as the active card shrinks.
    neighbourCard.get_transformed_position = () => [10 * controls._stateAdjustment.value, 2];
    const neighbour = new Actor({children: [neighbourCard]});
    const windows = [];
    const clients = [];
    const pointer = [];
    const settings = [];
    // A window and its preview, which moves with the overview's state.
    const openWindow = () => {
        const id = 20 - windows.length; // newer windows list first
        let frame = {x: 0, y: 0, width: 500, height: 350};
        let on = 0;
        let preview = null;
        const window = {
            get_workspace: () => ({index: () => on}),
            change_workspace_by_index(index, append) {
                assert.deepEqual([index, append], [1, false]);
                on = index;
                workspace.children.splice(workspace.children.indexOf(preview), 1);
                neighbour.children.push(preview);
            },
            get_title: () => 'Lifecycle normal',
            get_stable_sequence: () => id,
            get_frame_rect: () => frame,
            move_resize_frame(_userOp, x, y, width, height) {
                if (resizable)
                    frame = {x, y, width, height};
            },
        };
        windows.push(window);
        class Preview extends Actor {
            static $gtype = {name: 'FakeWindowPreview'};
        }
        const container = new Actor();
        container.get_transformed_position = () => [id * controls._stateAdjustment.value, 2];
        preview = new Preview({metaWindow: window, window_container: container});
        workspace.children.push(preview);
    };
    // As GNOME creates it: hidden, but opaque until a first search is cleared.
    const search = new Actor({visible: false, _searchResults: {_scrollView: {visible: true}}});
    const grid = new Actor();
    const searchEntry = new Actor();
    searchEntry.get_transformed_size = () => [5, 6];
    const dash = new Actor();
    dash.get_transformed_size = () => [7, 8];
    const controls = {
        _stateAdjustment: new Adjustment(),
        _workspacesDisplay: {_workspacesViews: [{_workspaces: [workspace, neighbour]}]},
        _appDisplay: new Actor(),
        _thumbnailsBox: null,
        _searchController: search,
        grab_key_focus() { focused.push('controls'); },
    };
    // The overview's swipe tracker: it takes a swipe once the fingers have moved
    // 16 units, follows it 300 units to a state and, on the end, eases back to
    // state 1, the nearest. It reads natural scrolling from the last setting.
    const swipe = {
        phases: [], handlers: new Map(), total: 0, taken: false, fingers: [],
        connect(name, callback) {
            const id = this.handlers.size + 1;
            this.handlers.set(id, [name, callback]);
            return id;
        },
        disconnect(id) { this.handlers.delete(id); },
        emit(name, ...args) {
            for (const [signal, callback] of this.handlers.values()) {
                if (signal === name)
                    callback(this, ...args);
            }
        },
        _touchpadGesture: {
            _touchpadSettings: {get_boolean: name => {
                assert.equal(name, 'natural-scroll');
                return settings.at(-1)?.value ?? false;
            }},
            _handleEvent(stage, event) {
                assert.equal(stage, fakes.global.stage);
                assert.equal(event.type(), fakes.Clutter.EventType.TOUCHPAD_SWIPE);
                const phase = event.get_gesture_phase();
                const [, dy] = event.get_gesture_motion_delta_unaccelerated();
                swipe.phases.push([phase, event.get_time()]);
                swipe.fingers.push(event.get_touchpad_gesture_finger_count());
                assert.deepEqual(event.get_coords(), [640, 400]);
                if (phase === 'BEGIN') {
                    swipe.total = 0;
                    swipe.taken = false;
                } else if (phase === 'UPDATE') {
                    swipe.total -= dy;
                    if (swipe.total < 16 && !swipe.taken)
                        return;
                    swipe.taken = true;
                    controls._stateAdjustment.value = 1 + swipe.total / 300;
                    swipe.emit('update', controls._stateAdjustment.value);
                } else {
                    controls._stateAdjustment.ease(1, {duration: 220, mode: 3});
                    controls._appDisplay.ease({opacity: 200, duration: 100, mode: 3});
                    swipe.emit('end', 220, 1);
                }
            },
        },
    };
    const fakes = {
        Clutter: {Actor, AnimationMode: {EASE_OUT_QUAD: 3, EASE_OUT_SINE: 7},
            InputDeviceType: {POINTER_DEVICE: 0},
            EventType: {TOUCHPAD_SWIPE: 'touchpad-swipe'},
            TouchpadGesturePhase: {BEGIN: 'BEGIN', UPDATE: 'UPDATE', END: 'END'}},
        St: {Adjustment, Widget: Actor},
        Gio: {
            _promisify() {},
            SubprocessFlags: {NONE: 0},
            SubprocessLauncher: class {
                setenv() {}
                spawnv(argv) {
                    assert.deepEqual(argv, ['/usr/bin/python3', '/proof-lib/tuna-window-lifecycle-client.py']);
                    openWindow();
                    const client = {exited: false, get_if_exited() { return this.exited; },
                        force_exit() { this.exited = true; }};
                    clients.push(client);
                    return client;
                }
            },
            Settings: class {
                constructor({schema_id: schema}) { this.schema = schema; }
                set_boolean(name, value) { settings.push({schema: this.schema, name, value}); }
            },
            FileCreateFlags: {NONE: 0},
            File: {new_for_path: path => ({replace: () => ({path, close() {}})})},
        },
        GLib: {
            getenv: name => name === 'GREF_OUT' ? out : null,
            get_tmp_dir: () => out,
            get_monotonic_time: () => 0,
            file_set_contents: (path, text) => {
                if (path.includes('/gref-transitions-command-'))
                    return;
                assert.equal(path, `${out}/overview-transitions.json`);
                writeFileSync(path, text);
                saved = JSON.parse(text);
            },
        },
        Shell: {Screenshot: class {
            async screenshot(_cursor, stream) { writeFileSync(stream.path, 'fake frame'); }
        }},
        Config: {PACKAGE_VERSION: 'fake, not GNOME output'},
        Main: {
            layoutManager: {primaryIndex: 0, primaryMonitor: {x: 0, y: 0, width: 1280, height: 800}},
            overview: {
                _swipeTracker: swipe,
                visible: true, animationInProgress: false, _overview: {controls},
                hide() { this.visible = false; },
                show() { this.visible = true; },
                dash: Object.assign(dash, {showAppsButton: {set checked(on) {
                    controls._stateAdjustment.ease(on ? 2 : 1, {duration: 200, mode: 7});
                    // Longer than its delay leaves before the next sample.
                    grid.ease({opacity: on ? 200 : 100, duration: 300, delay: 120, mode: 3});
                    // Replaced at once: GNOME does not run the first one.
                    controls._appDisplay.ease({opacity: 1, duration: 200, mode: 3});
                    controls._appDisplay.ease({opacity: on ? 254 : 255, duration: 200, mode: 3});
                }}}),
                searchEntry: Object.assign(searchEntry, {
                    grab_key_focus() { focused.push('entry'); },
                    set_text(text) {
                        const on = text !== '';
                        search._searchResults._scrollView.visible = on && searches-- > 0;
                        search.visible = true;
                        search.ease({opacity: on ? 255 : 0, duration: 200, mode: 3,
                            onComplete: () => (search.visible = on)});
                    },
                }),
            },
        },
        Scripting: {sleep: async () => {
            for (const target of [search, grid, controls._appDisplay, controls._stateAdjustment]) {
                for (const transition of [...target.transitions.values()].filter(t => !t.paused))
                    transition.finish();
            }
        }, disableHelperAutoExit: async () => {}},
        global: {
            workspace_manager: {get_active_workspace_index: () => 0},
            get_window_actors: () => windows.map(w => ({meta_window: w})),
            stage: {
                context: {get_backend: () => ({get_default_seat: () => ({create_virtual_device: () => ({
                    notify_absolute_motion: (_time, x, y) => pointer.push([x, y]),
                })})})},
                connect: (_name, callback) => setImmediate(callback),
                disconnect() {},
                queue_redraw() {},
            },
        },
        print: line => stdout.push(line),
        printerr() {},
    };
    const script = new Function(...Object.keys(fakes),
        `"use strict";\n${source}\nreturn {run};`)(...Object.values(fakes));
    return {script, stdout, focused, grid, clients, pointer, settings, swipe, saved: () => saved};
}

// A query without results fails, and the record says where: in the unsampled
// first search, or in the sampled one.
for (const [searches, stage, directions] of [
    [0, 'fixture', []],
    [1, 'search-show', ['app-grid-show', 'app-grid-hide', 'search-show']],
]) {
    const broken = load({searches});
    await assert.rejects(broken.script.run(), /timed out waiting for results for calc/);
    assert.equal(broken.saved().stage, stage);
    assert.match(broken.saved().error, /results for calc/);
    assert.deepEqual(broken.saved().directions.map(d => d.name), directions);
    assert(!broken.stdout.includes('GREF overview transitions done'));
}

// A swipe the tracker does not take, or reads without natural scrolling, fails
// at its own stage with no window open and leaves no handler on the tracker.
for (const [message, change] of [
    [/GNOME did not take the swipe/, refusing => {
        refusing.swipe._touchpadGesture._handleEvent = () => {};
    }],
    [/the tracker reads natural-scroll as false/, refusing => {
        refusing.swipe._touchpadGesture._touchpadSettings.get_boolean = () => false;
    }],
]) {
    const refusing = load();
    change(refusing);
    await assert.rejects(refusing.script.run(), message);
    assert.equal(refusing.saved().stage, 'app-grid-swipe-return');
    assert.equal(refusing.saved().directions.length, 6);
    assert.equal(refusing.swipe.handlers.size, 0);
    assert.equal(refusing.clients.length, 0);
}

// A window that never takes its size fails the fixture of the windowed
// directions, after the others are sampled, and leaves no client running.
const stuck = load({resizable: false});
await assert.rejects(stuck.script.run(), /timed out waiting for window 1 at 640x360/);
assert.equal(stuck.saved().stage, 'window fixture');
assert.equal(stuck.saved().directions.length, 6);
assert.equal(stuck.saved().app_grid_swipe.settled.state, 1);
assert.deepEqual(stuck.clients.map(c => c.exited), [true]);

const fake = load();
// The delayed fade as drawn at each sample.
const fade = [];
const emit = fake.grid.constructor.prototype.ease;
fake.grid.ease = function (props) {
    emit.call(this, props);
    const transition = this.get_transition('opacity');
    const advance = transition.advance;
    transition.advance = function (ms) {
        fade.push(ms);
        advance.call(this, ms);
    };
};
await fake.script.run();
assert.equal(fake.stdout.at(-1), 'GREF overview transitions done');
const [show, , search, clear, searchApps, clearApps, showWindows, hideWindows] = fake.saved().directions;
assert.deepEqual([showWindows.name, hideWindows.name], ['app-grid-show-windows', 'app-grid-hide-windows']);
// A landscape and a portrait window, with the pointer off their previews.
assert.deepEqual(showWindows.windows,
    [{id: 20, frame: [40, 80, 640, 360]}, {id: 19, frame: [540, 80, 360, 560]}]);
assert.deepEqual(fake.pointer, [[20, 700]]);
assert.deepEqual(showWindows.samples[0].previews[0],
    {id: 19, visible: true, opacity: 255, paint_opacity: 255, rect: [19, 2, 3, 4]});
assert.deepEqual(showWindows.samples.map(s => s.previews[1].rect[0]), [20, 25, 30, 35, 40, 40, 40, 40, 40]);
assert.deepEqual(hideWindows.settled.previews.map(p => p.id), [19, 20]);
assert(!('previews' in show.samples[0]));
assert.deepEqual(fake.clients.map(c => c.exited), [true, true, true]);
// A third window on the second workspace, with the other two left where they were.
const neighbours = fake.saved().directions.slice(8);
assert.deepEqual(neighbours.map(d => d.name), ['app-grid-show-neighbour', 'app-grid-hide-neighbour']);
for (const direction of neighbours) {
    assert.deepEqual(direction.windows, showWindows.windows);
    assert.deepEqual(direction.neighbour_window, {id: 18, frame: [40, 80, 480, 320], workspace: 1});
    for (const record of [...direction.samples, direction.settled]) {
        assert.deepEqual(record.previews.map(p => p.id), [19, 20]);
        assert.deepEqual(record.neighbour.previews.map(p => p.id), [18]);
        assert.equal(record.neighbour.card.rect[1], 2);
    }
    assert(new Set(direction.samples.map(s => s.neighbour.card.rect[0])).size > 1);
}
assert(!('neighbour' in showWindows.samples[0]) && !('neighbour_window' in showWindows));
assert.deepEqual(fade.slice(0, 9), [0, 0, 0, 30, 80, 130, 180, 280, 300]);
assert.deepEqual(show.transitions, [
    {target: 'FakeAdjustment', property: 'value', duration_ms: 200, mode: 'EASE_OUT_SINE', delay_ms: 0, since_ms: 0},
    {target: 'FakeActor', property: 'opacity', duration_ms: 300, mode: 'EASE_OUT_QUAD', delay_ms: 120, since_ms: 0},
    {target: 'FakeActor', property: 'opacity', duration_ms: 200, mode: 'EASE_OUT_QUAD', delay_ms: 0, since_ms: 0},
]);
assert.deepEqual(show.samples.map(s => s.state), [1, 1.25, 1.5, 1.75, 2, 2, 2, 2, 2]);
assert.deepEqual(show.samples[0].card, {visible: true, opacity: 255, paint_opacity: 255, rect: [1, 2, 3, 4]});
assert.equal(show.samples[0].thumbnails, null);
assert.deepEqual(search.samples.map(s => s.t_ms), [0, 50, 100, 150, 200, 250]);
// The sampled search fades in from 0, as every search but a session's first does.
assert.deepEqual(search.samples.map(s => s.search_results.paint_opacity), [0, 63.75, 127.5, 191.25, 255, 255]);
assert.equal(search.settled.search_results.opacity, 255);
assert.deepEqual(clear.samples.map(s => s.search_results.paint_opacity), [255, 191.25, 127.5, 63.75, 0, 0]);
// The app grid is sampled with the search hidden and the entry unfocused.
assert.deepEqual([...new Set(show.samples.map(s => s.search_results.visible))], [false]);
assert.deepEqual(fake.focused, ['entry', 'controls', 'entry', 'entry']);
// Searching from Show Apps starts and ends on the app grid, state 2.
assert.deepEqual([searchApps.name, clearApps.name], ['search-show-app-grid', 'search-clear-app-grid']);
for (const direction of [searchApps, clearApps])
    assert.deepEqual([...new Set([...direction.samples, direction.settled].map(s => s.state))], [2]);
assert.deepEqual(searchApps.samples.map(s => s.search_results.paint_opacity), [0, 63.75, 127.5, 191.25, 255, 255]);
assert.deepEqual(clearApps.samples.map(s => s.search_results.paint_opacity), [255, 191.25, 127.5, 63.75, 0, 0]);
// The held swipe: natural scrolling set and read back, a BEGIN, six UPDATEs of
// three fingers at 100 ms intervals and an END at 616 ms, with a frame held
// after the fourth and the sixth, then a release that settles on the window picker.
const swipe = fake.saved().app_grid_swipe;
assert.deepEqual(fake.settings, [{schema: 'org.gnome.desktop.peripherals.touchpad', name: 'natural-scroll', value: true}]);
assert.equal(swipe.name, 'app-grid-swipe-return');
assert.deepEqual([swipe.fingers, swipe.natural_scroll], [3, true]);
assert.deepEqual(swipe.events.map(e => [e.phase, e.t_ms, e.dy]), [
    ['BEGIN', 0, 0], ['UPDATE', 100, -8], ['UPDATE', 200, -12], ['UPDATE', 300, -24],
    ['UPDATE', 400, -24], ['UPDATE', 500, -30], ['UPDATE', 600, -30], ['END', 616, 0],
]);
assert.deepEqual(fake.swipe.phases, swipe.events.map(e => [e.phase, 1000 + e.t_ms]));
assert.deepEqual([...new Set(fake.swipe.fingers)], [3]);
assert.deepEqual(swipe.held.map(h => h.t_ms), [400, 600]);
assert.deepEqual(swipe.held.map(h => h.png),
    ['overview-app-grid-swipe-held-0.png', 'overview-app-grid-swipe-held-1.png']);
assert.deepEqual(swipe.held.map(h => h.tracker_progress), [1 + 68 / 300, 1 + 128 / 300]);
assert.deepEqual(swipe.held.map(h => h.state), swipe.held.map(h => h.tracker_progress));
for (const held of swipe.held) {
    assert.deepEqual(Object.keys(held).sort(),
        ['app_display', 'card', 'dash', 'png', 'search_entry', 'search_results', 'state', 't_ms', 'thumbnails',
            'tracker_progress']);
    assert.equal(held.thumbnails, null);
    assert.equal(held.search_results.visible, false);
}
assert(swipe.held[1].card.rect[2] < swipe.held[0].card.rect[2]);
// The swipe alone measures the search entry and the dash.
for (const record of [...swipe.held, swipe.settled]) {
    assert.deepEqual(record.search_entry.rect, [1, 2, 5, 6]);
    assert.deepEqual(record.dash.rect, [1, 2, 7, 8]);
}
assert(!('search_entry' in show.samples[0]) && !('dash' in show.settled));
assert.deepEqual([swipe.release.duration_ms, swipe.release.end_progress], [220, 1]);
// The release's ease and its companion are held and seeked to each sample.
assert.deepEqual(swipe.release.transitions, [
    {target: 'FakeAdjustment', property: 'value', duration_ms: 220, mode: 'EASE_OUT_QUAD', delay_ms: 0, since_ms: 0},
    {target: 'FakeActor', property: 'opacity', duration_ms: 100, mode: 'EASE_OUT_QUAD', delay_ms: 0, since_ms: 0},
]);
const releaseTimes = [0, 50, 100, 150, 200, 250, 300, 350, 400];
assert.deepEqual(swipe.release.samples.map(s => s.t_ms), releaseTimes);
const from = swipe.held[1].state;
assert.deepEqual(swipe.release.samples.map(s => s.state),
    releaseTimes.map(t => from + (1 - from) * Math.min(t, 220) / 220));
assert.equal(swipe.release.samples.at(-1).app_display.opacity, 200);
for (const record of swipe.release.samples) {
    assert.deepEqual(record.search_entry.rect, [1, 2, 5, 6]);
    assert.deepEqual(record.dash.rect, [1, 2, 7, 8]);
    assert.equal(readFileSync(`${out}/${record.png}`, 'utf8'), 'fake frame');
}
assert.equal(swipe.release.samples[1].png, 'overview-app-grid-swipe-release-0050.png');
assert.equal(swipe.settled.png, 'overview-app-grid-swipe-settled.png');
assert.equal(swipe.settled.state, 1);
assert.equal(fake.swipe.handlers.size, 0);
for (const png of [...swipe.held.map(h => h.png), swipe.settled.png])
    assert.equal(readFileSync(`${out}/${png}`, 'utf8'), 'fake frame');
// Eight directions as before, then the two with a neighbouring window.
assert.equal(fake.saved().directions.length, 10);
NODE
mkdir "$TMP/fake-transitions"
node "$TMP/overview-transitions-tests.mjs" "$ROOT/tests/gnome-reference/overview-transitions.js" "$TMP/fake-transitions"
echo 'image fake' >"$TMP/fake-transitions/image.txt"
"$ROOT/scripts/tuna-overview-transitions-reference" --capture "$TMP/fake-transitions" \
    --out "$TMP/fake-transitions/reference.json" >/dev/null

# --overview-thumbnails likewise.
mkdir -p "$TMP/overview-thumbnails"
TUNA_GREF_TEST_MODE=overview-thumbnails TUNA_GREF_TEST_DIR="$TMP/overview-thumbnails" \
    PODMAN="$TMP/podman" "$ROOT/scripts/tuna-gnome-reference" \
        --overview-thumbnails --out "$TMP/out-overview-thumbnails" >"$TMP/overview-thumbnails.stdout"
grep -Fxq 'script GREF_SCRIPT=overview-thumbnails.js' "$TMP/out-overview-thumbnails/gnome-shell.log"
check_failure_log swipe-motion 'GREF swipe motion done' --overview-thumbnails
grep -Fq "capture incomplete (no 'GREF overview thumbnails done')" "$TMP/swipe-motion.stderr"
check_failure_log overview-thumbnails-error \
    'overview-thumbnails.json: stage=thumbnail-add error=fake thumbnail boom' --overview-thumbnails
check_annotation overview-thumbnails-error 'overview-thumbnails.js stage=thumbnail-add: fake thumbnail boom'
[ "$(grep -c 'overview-thumbnails\.js' "$ROOT/tests/gnome-reference/run.sh")" = 2 ]
grep -Fq -- '# --overview-thumbnails runs overview-thumbnails.js' "$TMP/help"

# overview-thumbnails.js itself, against a fake GNOME; the record it saves must
# satisfy the distiller.
mkdir "$TMP/fake-thumbnails"
node "$ROOT/scripts/lib/tuna-overview-thumbnails-tests.mjs" \
    "$ROOT/tests/gnome-reference/overview-thumbnails.js" "$TMP/fake-thumbnails"
echo 'image fake' >"$TMP/fake-thumbnails/image.txt"
"$ROOT/scripts/tuna-overview-thumbnails-reference" --capture "$TMP/fake-thumbnails" \
    --out "$TMP/fake-thumbnails/reference.json" >/dev/null

# --overview-drag likewise.
mkdir -p "$TMP/overview-drag"
TUNA_GREF_TEST_MODE=overview-drag TUNA_GREF_TEST_DIR="$TMP/overview-drag" \
    PODMAN="$TMP/podman" "$ROOT/scripts/tuna-gnome-reference" \
        --overview-drag --out "$TMP/out-overview-drag" >"$TMP/overview-drag.stdout"
grep -Fxq 'script GREF_SCRIPT=overview-drag.js' "$TMP/out-overview-drag/gnome-shell.log"
check_failure_log swipe-motion 'GREF swipe motion done' --overview-drag
grep -Fq "capture incomplete (no 'GREF overview drag done')" "$TMP/swipe-motion.stderr"
check_failure_log overview-drag-error \
    'overview-drag.json: stage=drag-begin error=fake drag boom' --overview-drag
check_annotation overview-drag-error 'overview-drag.js stage=drag-begin: fake drag boom'
[ "$(grep -c 'overview-drag\.js' "$ROOT/tests/gnome-reference/run.sh")" = 2 ]
grep -Fq -- '# --overview-drag runs overview-drag.js' "$TMP/help"

# overview-drag.js itself, against a fake GNOME; the record it saves must
# satisfy the distiller.
mkdir "$TMP/fake-drag"
node "$ROOT/scripts/lib/tuna-overview-drag-tests.mjs" \
    "$ROOT/tests/gnome-reference/overview-drag.js" "$TMP/fake-drag"
echo 'image fake' >"$TMP/fake-drag/image.txt"
"$ROOT/scripts/tuna-overview-drag-reference" --capture "$TMP/fake-drag" \
    --out "$TMP/fake-drag/reference.json" >/dev/null

# --overview-dash likewise.
mkdir -p "$TMP/overview-dash"
TUNA_GREF_TEST_MODE=overview-dash TUNA_GREF_TEST_DIR="$TMP/overview-dash" \
    PODMAN="$TMP/podman" "$ROOT/scripts/tuna-gnome-reference" \
        --overview-dash --out "$TMP/out-overview-dash" >"$TMP/overview-dash.stdout"
grep -Fxq 'script GREF_SCRIPT=overview-dash.js' "$TMP/out-overview-dash/gnome-shell.log"
check_failure_log swipe-motion 'GREF swipe motion done' --overview-dash
grep -Fq "capture incomplete (no 'GREF overview dash done')" "$TMP/swipe-motion.stderr"
check_failure_log overview-dash-error \
    'overview-dash.json: stage=dash-add error=fake dash boom' --overview-dash
check_annotation overview-dash-error 'overview-dash.js stage=dash-add: fake dash boom'
[ "$(grep -c 'overview-dash\.js' "$ROOT/tests/gnome-reference/run.sh")" = 2 ]
grep -Fq -- '# --overview-dash runs overview-dash.js' "$TMP/help"

# overview-dash.js itself, against a fake GNOME; the record it saves must
# satisfy the distiller.
mkdir "$TMP/fake-dash"
node "$ROOT/scripts/lib/tuna-overview-dash-tests.mjs" \
    "$ROOT/tests/gnome-reference/overview-dash.js" "$TMP/fake-dash"
echo 'image fake' >"$TMP/fake-dash/image.txt"
"$ROOT/scripts/tuna-overview-dash-reference" --capture "$TMP/fake-dash" \
    --out "$TMP/fake-dash/reference.json" >/dev/null

# --overview-hover-panel likewise.
mkdir -p "$TMP/overview-hover-panel"
TUNA_GREF_TEST_MODE=overview-hover-panel TUNA_GREF_TEST_DIR="$TMP/overview-hover-panel" \
    PODMAN="$TMP/podman" "$ROOT/scripts/tuna-gnome-reference" \
        --overview-hover-panel --out "$TMP/out-overview-hover-panel" >"$TMP/overview-hover-panel.stdout"
grep -Fxq 'script GREF_SCRIPT=overview-hover-panel.js' "$TMP/out-overview-hover-panel/gnome-shell.log"
check_failure_log swipe-motion 'GREF swipe motion done' --overview-hover-panel
grep -Fq "capture incomplete (no 'GREF overview hover panel done')" "$TMP/swipe-motion.stderr"
check_failure_log overview-hover-panel-error \
    'overview-hover-panel.json: stage=hover-leave error=fake hover boom' --overview-hover-panel
check_annotation overview-hover-panel-error 'overview-hover-panel.js stage=hover-leave: fake hover boom'
[ "$(grep -c 'overview-hover-panel\.js' "$ROOT/tests/gnome-reference/run.sh")" = 2 ]
grep -Fq -- '# --overview-hover-panel runs overview-hover-panel.js' "$TMP/help"
mkdir "$TMP/fake-hover"
node "$ROOT/scripts/lib/tuna-overview-hover-panel-tests.mjs" \
    "$ROOT/tests/gnome-reference/overview-hover-panel.js" "$TMP/fake-hover"
echo 'image fake' >"$TMP/fake-hover/image.txt"
"$ROOT/scripts/tuna-overview-hover-panel-reference" --capture "$TMP/fake-hover" \
    --out "$TMP/fake-hover/reference.json" >/dev/null

# --pointer-a11y runs its own script, with motion, and needs its own marker.
mkdir -p "$TMP/pointer-a11y"
TUNA_GREF_TEST_MODE=pointer-a11y TUNA_GREF_TEST_DIR="$TMP/pointer-a11y" \
    PODMAN="$TMP/podman" "$ROOT/scripts/tuna-gnome-reference" \
        --pointer-a11y --out "$TMP/out-pointer-a11y" >"$TMP/pointer-a11y.stdout" 2>"$TMP/pointer-a11y.stderr"
grep -Fxq 'script GREF_SCRIPT=pointer-a11y.js' "$TMP/out-pointer-a11y/gnome-shell.log"
rm -f "$TMP/success/attempts"
check_failure_log success 'GREF workspace motion done' --pointer-a11y
grep -Fq "capture incomplete (no 'GREF pointer a11y done')" "$TMP/success.stderr"
[ "$(grep -c 'pointer-a11y\.js' "$ROOT/tests/gnome-reference/run.sh")" = 2 ]
if grep -q '^::' "$TMP/pointer-a11y.stderr"; then
    echo 'a clean pointer-a11y capture must not be annotated' >&2
    exit 1
fi

# A complete pointer-a11y record outlives a GNOME Shell that fails while
# shutting down: kept with one warning, from whichever attempt has it.
for attempt in 1 2; do
    mode="shutdown-good-done-$attempt"
    mkdir -p "$TMP/$mode"
    if ! TUNA_GREF_TEST_MODE="$mode" TUNA_GREF_TEST_DIR="$TMP/$mode" \
        PODMAN="$TMP/podman" "$ROOT/scripts/tuna-gnome-reference" \
            --pointer-a11y --out "$TMP/out-$mode" >"$TMP/$mode.stdout" 2>"$TMP/$mode.stderr"; then
        echo "$mode: a complete record must be kept" >&2
        exit 1
    fi
    [ "$(cat "$TMP/$mode/attempts")" = "$attempt" ]
    [ "$(grep -c '^::' "$TMP/$mode.stderr")" = 1 ]
    grep '^::warning title=GNOME 51 reference capture::' "$TMP/$mode.stderr" | grep -Fq 'session exit 139'
    grep -Fxq "fake GNOME diagnostic from attempt $attempt" "$TMP/out-$mode/gnome-shell.log"
done

# Without the marker, or a readable record free of errors, it still fails.
check_failure_log shutdown-none-done-1 'fake GNOME diagnostic from attempt 2' --pointer-a11y
# The status is that of the attempt whose line is quoted.
check_annotation shutdown-none-done-1 'pointer-a11y.js stage=unknown: GREF pointer a11y done (session exit 139)'
check_failure_log shutdown-none-done-2 'GREF pointer a11y done' --pointer-a11y
check_annotation shutdown-none-done-2 'pointer-a11y.js stage=unknown: GREF pointer a11y done (session exit 139)'
check_failure_log shutdown-broken-done-2 'GREF pointer a11y done' --pointer-a11y
check_failure_log shutdown-error-done-2 'GREF pointer a11y done' --pointer-a11y
check_annotation shutdown-error-done-2 'pointer-a11y.js stage=chooser: fake boom (session exit 139)'
check_failure_log shutdown-good-stall-2 'session exit status: 139' --pointer-a11y
check_annotation shutdown-good-stall-2 'pointer-a11y.js stage=unknown: no GREF line (session exit 139)'
# Every other mode fails on a non-zero exit, marker or not.
check_failure_log motion-shutdown 'GREF workspace motion done'
check_annotation motion-shutdown 'workspace-motion.js stage=unknown: GREF workspace motion done (session exit 139)'
if grep -q '^::warning ' "$TMP"/shutdown-{none,broken,error}-*.stderr "$TMP/shutdown-good-stall-2.stderr" \
    "$TMP/motion-shutdown.stderr"; then
    echo 'a rejected capture must not be reported as kept' >&2
    exit 1
fi

# --ibus-candidates runs its own script and needs its own marker; a complete
# record outlives a failed shutdown, as pointer-a11y's does.
run_ibus_candidates() {
    mkdir -p "$TMP/$1"
    TUNA_GREF_TEST_MODE="$1" TUNA_GREF_TEST_DIR="$TMP/$1" \
        PODMAN="$TMP/podman" "$ROOT/scripts/tuna-gnome-reference" \
            --ibus-candidates --out "$TMP/out-$1" >"$TMP/$1.stdout" 2>"$TMP/$1.stderr"
}
run_ibus_candidates ibus-candidates
grep -Fxq 'script GREF_SCRIPT=ibus-candidates.js' "$TMP/out-ibus-candidates/gnome-shell.log"
# image.txt names the ibus the popup was drawn for.
grep -Eq ' rpm -q .* ibus( |$)' "$TMP/ibus-candidates/rpm-query"
if grep -q '^::' "$TMP/ibus-candidates.stderr"; then
    echo 'a clean ibus-candidates capture must not be annotated' >&2
    exit 1
fi
grep -Fq -- '# --ibus-candidates runs ibus-candidates.js' "$TMP/help"
rm -f "$TMP/success/attempts"
check_failure_log success 'GREF workspace motion done' --ibus-candidates
grep -Fq "capture incomplete (no 'GREF ibus candidates done')" "$TMP/success.stderr"
run_ibus_candidates ibus-shutdown-good
[ "$(grep -c '^::warning title=GNOME 51 reference capture::ibus-candidates.js: ' "$TMP/ibus-shutdown-good.stderr")" = 1 ]
check_failure_log ibus-shutdown-error 'GREF ibus candidates done' --ibus-candidates
check_annotation ibus-shutdown-error 'ibus-candidates.js stage=popup: fake no popup (session exit 139)'

# ibus-candidates.js itself, against a fake GNOME: its imports become
# arguments, and typing "ni" shows the fake popup.
cat >"$TMP/ibus-candidates-tests.mjs" <<'NODE'
import assert from 'node:assert/strict';
import {readFileSync, writeFileSync} from 'node:fs';

const source = readFileSync(process.argv[2], 'utf8')
    .replace(/^import .*;$/gm, '').replace(/^export /gm, '');

function actor(rect, {classes = [], style = {}, ...more} = {}) {
    return {
        mapped: true, visible: true,
        get_transformed_position: () => rect.slice(0, 2),
        get_transformed_size: () => rect.slice(2),
        has_style_pseudo_class: name => classes.includes(name),
        get_theme_node: () => ({
            get_length: name => style[name] ?? 0,
            get_padding: () => 6,
            get_border_width: () => 1,
            get_border_radius: () => 8,
            get_font: () => ({to_string: () => 'Fake 11'}),
            get_background_color: () => ({to_string: () => '#010203ff'}),
            get_foreground_color: () => ({to_string: () => '#040506ff'}),
        }),
        ...more,
    };
}
const label = (rect, text) => actor(rect, {
    text, clutter_text: {get_layout: () => ({get_unknown_glyphs_count: () => 0})},
});

// texts: what GNOME's popup shows; engineDies, engineReady, focus, popupShows: the fixture's faults.
function load({texts = ['你', '尼', '泥'], engineReady = true, engineDies = false, focus = true, popupShows = true} = {}) {
    const files = new Map(), log = [], typed = [], processes = [], windows = [];
    const content = actor([600, 420, 100, 120], {style: {spacing: 6}});
    const popup = actor([600, 414, 100, 126], {
        mapped: false,
        style: {'-arrow-rise': 6},
        _arrowSide: 0,
        bin: {get_child: () => content},
        // No width: GTK 4 reports its caret so, and GNOME passes it on.
        _dummyCursor: actor([610, 394, 0, 20]),
        _candidateArea: Object.assign(actor([606, 426, 88, 108]), {
            orientation: 1,
            _buttonBox: actor([0, 0, 0, 0], {visible: false}),
            _candidateBoxes: Array.from({length: 16}, (_, i) => actor([606, 426 + 36 * i, 88, 36], {
                classes: i === 0 ? ['selected'] : [], visible: i < texts.length,
                _indexLabel: label([618, 432 + 36 * i, 14, 24], `${i + 1}`),
                _candidateLabel: label([632, 432 + 36 * i, 15, 24], texts[i]),
            })),
        }),
    });
    const manager = {_ready: true, _currentEngineName: 'xkb:us::eng', _candidatePopup: popup};
    const Main = {
        overview: {visible: true, hide() { this.visible = false; }},
        inputMethod: {currentFocus: null},
        layoutManager: {primaryMonitor: {width: 1280, height: 800}},
    };
    const display = {focus_window: null};
    const fakes = {
        Clutter: {
            InputDeviceType: {KEYBOARD_DEVICE: 'keyboard'}, KeyState: {PRESSED: 1, RELEASED: 0},
            Orientation: {VERTICAL: 1, HORIZONTAL: 0}, KEY_n: 'n', KEY_i: 'i',
        },
        Gio: {
            _promisify() {},
            SubprocessFlags: {NONE: 0},
            SubprocessLauncher: class {
                env = {};
                setenv(name, value) { this.env[name] = value; }
                set_stdout_file_path(path) { this.path = path; }
                spawnv(argv) {
                    const process = {argv, env: this.env, exited: false,
                        get_identifier() { return this.exited ? null : '1'; },
                        force_exit() { this.exited = true; }};
                    processes.push(process);
                    if (argv.some(a => a.includes('tuna-ibus-test-engine'))) {
                        process.exited = engineDies;
                        if (engineReady && !engineDies) {
                            files.set(this.path, 'tuna-ibus-test-engine: ready\n');
                            manager._currentEngineName = 'tuna-test';
                        }
                    } else {
                        const window = {
                            get_title: () => argv.at(-1),
                            get_frame_rect: () => ({x: 400, y: 300, width: 480, height: 200}),
                        };
                        windows.push({mapped: true, meta_window: window});
                        display.focus_window = window;
                        Main.inputMethod.currentFocus = focus ? {} : null;
                    }
                    return process;
                }
            },
            FileCreateFlags: {NONE: 0},
            File: {new_for_path: path => ({replace: () => ({close: () => files.set(path, 'png')})})},
            Settings: class { get_string() { return 'blue'; } },
        },
        GLib: {
            getenv: () => null, get_monotonic_time: () => 0,
            file_set_contents: (path, text) => files.set(path, text),
            file_get_contents: path => {
                if (!files.has(path))
                    throw new Error('no such file');
                return [true, new TextEncoder().encode(files.get(path))];
            },
        },
        Shell: {Screenshot: class { async screenshot() {} }},
        St: {
            Side: {TOP: 0, RIGHT: 1, BOTTOM: 2, LEFT: 3}, Corner: {TOPLEFT: 0},
        },
        Config: {PACKAGE_VERSION: 'fake'},
        getIBusManager: () => manager,
        Main,
        Scripting: {sleep: async () => {}, waitLeisure: async () => {}, disableHelperAutoExit: async () => {}},
        global: {
            display, get_window_actors: () => windows,
            stage: {context: {get_backend: () => ({get_default_seat: () => ({create_virtual_device: () => ({
                notify_keyval: (_time, key, state) => {
                    if (state !== 1)
                        return;
                    typed.push(key);
                    popup.mapped = popupShows && typed.join('') === 'ni';
                },
            })})})}},
        },
        print: line => log.push(line),
        printerr: () => {},
    };
    const run = new Function(...Object.keys(fakes), `"use strict";\n${source}\nreturn run;`)(...Object.values(fakes));
    return {run, log, typed, processes,
        saved: () => JSON.parse(files.get('/out/ibus-candidates.json')), shot: () => files.has('/out/ibus-candidates.png')};
}

const complete = load();
await complete.run();
assert(complete.log.includes('GREF ibus candidates done'));
assert.deepEqual(complete.typed, ['n', 'i']);
assert(complete.shot());
assert.equal(complete.processes.length, 2);
assert.equal(complete.processes[1].env.GTK_IM_MODULE, 'wayland');
assert(complete.processes.every(p => p.exited), 'the engine and the client were left running');
writeFileSync(process.argv[3], JSON.stringify(complete.saved()));

for (const [stage, error, faults] of [
    ['engine', /ready/, {engineReady: false}],
    ['engine', /exited/, {engineDies: true}],
    ['client', /input method/, {focus: false}],
    ['popup', /candidate popup/, {popupShows: false}],
    ['candidates', /你,尼 /, {texts: ['你', '尼']}],
    ['candidates', /你,泥,尼 /, {texts: ['你', '泥', '尼']}],
]) {
    const fake = load(faults);
    await assert.rejects(fake.run(), error);
    assert.equal(fake.saved().stage, stage);
    assert.match(fake.saved().error, error);
    assert.equal(fake.saved().popup, undefined);
    assert(!fake.log.includes('GREF ibus candidates done'));
    assert(fake.processes.length > 0 && fake.processes.every(p => p.exited), `${stage}: a process was left running`);
}
NODE
mkdir -p "$TMP/ibus-record"
node "$TMP/ibus-candidates-tests.mjs" "$ROOT/tests/gnome-reference/ibus-candidates.js" \
    "$TMP/ibus-record/ibus-candidates.json"
# The record the script writes is one the distiller takes.
printf 'image fake\ngnome-shell-0-fake\nibus-0-fake\n' >"$TMP/ibus-record/image.txt"
printf '\211PNG\r\n\032\nfake' >"$TMP/ibus-record/ibus-candidates.png"
python3 -I "$ROOT/scripts/tuna-ibus-candidates-reference" --capture "$TMP/ibus-record" \
    --out "$TMP/ibus-record/reference.json" >/dev/null

# --close-dialog runs its own script and needs its own marker.
mkdir -p "$TMP/close-dialog"
TUNA_GREF_TEST_MODE=close-dialog TUNA_GREF_TEST_DIR="$TMP/close-dialog" \
    PODMAN="$TMP/podman" "$ROOT/scripts/tuna-gnome-reference" \
        --close-dialog --out "$TMP/out-close-dialog" >"$TMP/close-dialog.stdout" 2>"$TMP/close-dialog.stderr"
grep -Fxq 'script GREF_SCRIPT=close-dialog.js' "$TMP/out-close-dialog/gnome-shell.log"
grep -Fxq 'GREF close dialog done' "$TMP/out-close-dialog/gnome-shell.log"
if grep -q '^::error ' "$TMP/close-dialog.stderr"; then
    echo 'a successful close-dialog capture must not be annotated as an error' >&2
    exit 1
fi
check_failure_log close-dialog-missing 'GREF close dialog error: fake no dialog' --close-dialog
grep -Fq "capture incomplete (no 'GREF close dialog done')" "$TMP/close-dialog-missing.stderr"
check_annotation close-dialog-missing 'close-dialog.js stage=unknown: GREF close dialog error: fake no dialog'

# The pair's comparison crops to the hung window, and says when the sides differ.
mkdir -p "$TMP/pair/gnome" "$TMP/pair/tuna"
cat >"$TMP/fake-python" <<'STUB'
#!/usr/bin/env bash
shift 4
echo 'state mean off%'
printf 'compared %s\n' "$@"
STUB
chmod +x "$TMP/fake-python"
# Usage: compare_pair APP_ID RECT [GITHUB_ACTIONS]
compare_pair() {
    printf '{"windows":[{"title":"Hung","rect":[320,206,640,420]}]}\n' >"$TMP/pair/gnome/24-close-dialog.state.json"
    printf '{"windows":[{"app_id":"%s","rect":%s}],"layers":[{"namespace":"tuna-panel","rect":[0,0,1280,32]},{"namespace":"tuna-close-dialog","rect":[0,0,1280,800]}]}\n' "$1" "$2" >"$TMP/pair/tuna/24-close-dialog.json"
    rm -f "$TMP/pair/summary"
    GITHUB_ACTIONS="${3:-}" GITHUB_STEP_SUMMARY="$TMP/pair/summary" TUNA_COMPARE_PYTHON="$TMP/fake-python" \
        "$ROOT/scripts/lib/tuna-close-dialog-compare" "$TMP/pair/gnome" "$TMP/pair/tuna" "$TMP/pair/out" \
        >"$TMP/pair/stdout" 2>"$TMP/pair/stderr"
}
compare_pair tuna-test-hung '[320,206,640,420]'
[ "$(grep '^compared ' "$TMP/pair/stdout")" = "$(printf 'compared 24-close-dialog\ncompared 24-close-dialog:320,206,640,420')" ]
if grep -q DIFFER "$TMP/pair/stdout"; then
    echo 'equal window rectangles reported as different' >&2
    exit 1
fi
compare_pair tuna-test-hung '[320,200,640,420]'
grep -Fq 'GNOME 51 320,206,640,420, Tuna Desktop 320,200,640,420' "$TMP/pair/stdout"
for text in DIFFER 'compared 24-close-dialog:320,206,640,420' 'compared 24-close-dialog:320,200,640,420'; do
    grep -Fq "$text" "$TMP/pair/stdout"
    grep -Fq "$text" "$TMP/pair/summary"
done
if compare_pair other-app '[320,206,640,420]'; then
    echo 'expected a pair without the hung window to fail' >&2
    exit 1
fi

# In GitHub Actions the result is also readable from the job's notices.
pair_expect() { [ "$1" = "$2" ] || { printf 'close-dialog pair: expected %s, got %s\n' "$2" "$1" >&2; exit 1; }; }
pair_notice() { sed -n "s/^::notice title=P-WM-11 $1:://p" "$TMP/pair/stdout"; }
# The last two entries are outside the dialog, or in it without being asked for.
cat >"$TMP/pair/gnome/24-close-dialog.json" <<'JSON'
[{"class":"panel","name":"panel","type":"Panel","rect":[0,0,1280,32],"fg":"#ffffffff"},
 {"class":"modal-dialog close-dialog","name":null,"type":"StBoxLayout","rect":[440,300,400,220],"font":"Sans 11","fg":"#ffffffff","bg":"#36363aff"},
 {"class":"message-dialog-title","name":null,"type":"StLabel","rect":[470,320,340,30],"text":"100%\n“Hung” Is Not Responding","font":"Sans Bold 15","fg":"#ffffffff","bg":"#00000000"},
 {"class":"message-dialog-description","name":null,"type":"StLabel","rect":[470,360,340,60],"text":"You may choose","font":"Sans 11","fg":"#ffffffff","bg":"#00000000"},
 {"class":"modal-dialog-button","name":null,"type":"StButton","rect":[460,460,170,40],"text":"Force Quit","font":"Sans Bold 11","fg":"#ffffffff","bg":"#4a4a4eff"},
 {"class":"modal-dialog-button","name":null,"type":"StButton","rect":[650,460,170,40],"text":"Wait","font":"Sans Bold 11","fg":"#ffffffff","bg":"#4a4a4eff"},
 {"class":"modal-dialog-button-box","name":null,"type":"StBoxLayout","rect":[440,450,400,60]},
 {"class":"button","name":null,"type":"StButton","rect":[10,10,50,20],"text":"Wait"}]
JSON
compare_pair tuna-test-hung '[320,200,640,420]'
if grep -q '^::' "$TMP/pair/stdout"; then
    echo 'close-dialog comparison printed workflow commands outside GitHub Actions' >&2
    exit 1
fi
pair_expect "$(cat "$TMP/pair/stdout")" "$(cat "$TMP/pair/out/comparison.txt")"
compare_pair tuna-test-hung '[320,200,640,420]' true
pair_expect "$(grep -c '^::' "$TMP/pair/stdout")" 3
pair_expect "$(pair_notice 'close dialog comparison')" \
    'Hung window (x,y,w,h): GNOME 51 320,206,640,420, Tuna Desktop 320,200,640,420%0AThe window rectangles DIFFER: the crop is compared at both.%0Astate mean off%25%0Acompared 24-close-dialog%0Acompared 24-close-dialog:320,206,640,420%0Acompared 24-close-dialog:320,200,640,420'
gnome_notice="$(pair_notice 'GNOME 51 dialog')"
[[ "$gnome_notice" == *'"text":"100%25\n“Hung” Is Not Responding"'* ]]
pair_expect "$(printf '%s\n' "$gnome_notice" | sed 's/%25/%/g' | jq -c '[.[] | [.class, .rect[0]]]')" \
    '[["modal-dialog close-dialog",440],["message-dialog-title",470],["message-dialog-description",470],["modal-dialog-button",460],["modal-dialog-button",650]]'
pair_expect "$(printf '%s\n' "$gnome_notice" | sed 's/%25/%/g' | jq -c '.[4]')" \
    '{"class":"modal-dialog-button","type":"StButton","rect":[650,460,170,40],"text":"Wait","font":"Sans Bold 11","fg":"#ffffffff","bg":"#4a4a4eff"}'
pair_expect "$(pair_notice 'Tuna Desktop dialog')" \
    '{"window":[320,200,640,420],"layers":[{"namespace":"tuna-close-dialog","rect":[0,0,1280,800]}]}'
if grep '^::' "$TMP/pair/out/comparison.txt" "$TMP/pair/summary"; then
    echo 'close-dialog notices reached comparison.txt or the step summary' >&2
    exit 1
fi
# A dialog detail that is missing, malformed or too long does not fail the pair.
jq '.[1].font = ("x" * 4000)' "$TMP/pair/gnome/24-close-dialog.json" >"$TMP/pair/long.json"
for bad in missing '' 'not json' '[]' '{"error":1}' long; do
    case "$bad" in
        missing) rm "$TMP/pair/gnome/24-close-dialog.json" ;;
        long) cp "$TMP/pair/long.json" "$TMP/pair/gnome/24-close-dialog.json" ;;
        *) printf '%s' "$bad" >"$TMP/pair/gnome/24-close-dialog.json" ;;
    esac
    compare_pair tuna-test-hung '[320,206,640,420]' true
    pair_expect "$(grep -c '^::' "$TMP/pair/stdout")" 3
    [[ "$(pair_notice 'GNOME 51 dialog')" == 'not available'* ]]
done
if compare_pair other-app '[320,206,640,420]' true || grep '^::' "$TMP/pair/stdout"; then
    echo 'expected a pair without the hung window to fail without notices' >&2
    exit 1
fi

# --settings-scenes runs its own script and needs its own marker (P-ST-11, #365).
node --input-type=module --check <"$ROOT/tests/gnome-reference/settings-scenes.js"
mkdir -p "$TMP/settings-scenes"
TUNA_GREF_TEST_MODE=settings-scenes TUNA_GREF_TEST_DIR="$TMP/settings-scenes" \
    PATH="$TMP:$PATH" PODMAN="$TMP/podman" "$ROOT/scripts/tuna-gnome-reference" \
        --settings-scenes --out "$TMP/out-settings-scenes" >/dev/null 2>&1
grep -Fxq 'script GREF_SCRIPT=settings-scenes.js' "$TMP/out-settings-scenes/gnome-shell.log"

# --notifications runs its own script and needs its own marker (P-NT-03, #3278).
node --input-type=module --check <"$ROOT/tests/gnome-reference/notifications.js"
mkdir -p "$TMP/notifications"
TUNA_GREF_TEST_MODE=notifications TUNA_GREF_TEST_DIR="$TMP/notifications" \
    PODMAN="$TMP/podman" "$ROOT/scripts/tuna-gnome-reference" \
        --notifications --out "$TMP/out-notifications" >/dev/null 2>&1
grep -Fxq 'script GREF_SCRIPT=notifications.js' "$TMP/out-notifications/gnome-shell.log"
# The lock screen lists notifications in arrival order, so the script must send
# them one at a time: run it against a fake shell where each later sender is
# faster than the one before.
cat >"$TMP/notify-order.mjs" <<'JS'
import {readFileSync} from 'node:fs';

let now = 0, delay = 1600, locked = false;
const pending = [], sources = [], frames = {};
const settings = {};
const tray = {_banner: null, _bannerBin: {y: 0}, getSources: () => sources};

class Widget {
    visible = true;
    mapped = true;
    get_children() { return []; }
    get_style_class_name() { return null; }
    get_name() { return null; }
}
class Label extends Widget {
    constructor(text) { super(); this.text = text; }
}
const policy = (title, key) =>
    settings[`tuna-capture-${title.split(' ').pop().toLowerCase()}/`]?.[key];
function screen() {
    if (!locked)
        return tray._banner ? [tray._banner.summary] : [];
    return sources.filter(s => policy(s.title, 'show-in-lock-screen') !== false).flatMap(s =>
        policy(s.title, 'details-in-lock-screen')
            ? [s.title, ...s.notifications.map(n => n.summary)]
            : [s.title, `${s.notifications.length}`]);
}
globalThis.global = {stage: Object.assign(new Widget(),
    {get_children: () => screen().map(text => new Label(text))})};
globalThis.print = () => {};
globalThis.printerr = console.error;

// FAULT=banner-leaves: the banner goes while its frame is taken.
// FAULT=no-second-mail: the second locked mail notification is never listed,
// and reading the clients and taking the failure's frame fail too.
const fault = process.env.FAULT;
const errors = [];
if (fault)
    globalThis.printerr = line => errors.push(line);

function arrive({client, app, urgency}) {
    if (fault === 'no-second-mail' && locked && app === 'mail' && urgency === 'critical')
        return;
    const title = `Tuna Capture ${app === 'mail' ? 'Mail' : 'Chat'}`;
    let source = sources.find(s => s.title === title);
    // GNOME puts a new source above the ones already listed.
    if (!source)
        sources.unshift(source = {title, notifications: [], policy: {showInLockScreen: true},
            get unseenCount() { return this.notifications.length; }});
    const notification = {client, summary: `${app} ${urgency} summary`};
    source.notifications.push(notification);
    if (!locked) {
        tray._banner = {summary: notification.summary,
            expanded: urgency === 'critical' || app === 'chat'};
    }
}
function leave(client) {
    for (const source of [...sources]) {
        source.notifications = source.notifications.filter(n => n.client !== client);
        if (!source.notifications.length)
            sources.splice(sources.indexOf(source), 1);
    }
    tray._banner = null;
}

const Gio = {
    _promisify() {},
    FileCreateFlags: {}, FileQueryInfoFlags: {}, SubprocessFlags: {},
    Settings: class {
        constructor({path}) { this.values = settings[path?.split('/').slice(-2).join('/')] ??= {}; }
        set_boolean(key, value) { this.values[key] = value; }
    },
    Subprocess: {new([, , , app, urgency]) {
        const client = {force_exit: () => leave(client)};
        pending.push({client, app, urgency, at: now + delay});
        delay /= 2;
        return client;
    }},
    File: {new_for_path: () => ({
        query_info: () => ({get_size: () => 1}),
        replace: () => ({close() {}}),
    })},
};
const GLib = {
    getenv: () => null,
    file_set_contents(path) {
        const state = path.split('/').pop().replace('.json', '');
        frames[state] = screen();
    },
};
const Shell = {Screenshot: class {
    static async composite_to_stream() {}
    async screenshot() {
        if (fault === 'banner-leaves')
            tray._banner = null;
    }
    async screenshot_stage_to_content() {
        if (fault === 'no-second-mail')
            throw new Error('no frame');
        return [{get_texture: () => ({get_width: () => 1, get_height: () => 1})}];
    }
}};
const Scripting = {
    async disableHelperAutoExit() {},
    async waitLeisure() {},
    async sleep(ms) {
        now += ms;
        for (const sent of pending.filter(p => p.at <= now).sort((a, b) => a.at - b.at)) {
            pending.splice(pending.indexOf(sent), 1);
            arrive(sent);
        }
    },
};
const Main = {
    overview: {visible: false, hide() {}},
    screenShield: {lock() { locked = true; }, get locked() { return locked; }},
    messageTray: tray,
};

const script = readFileSync(process.argv[2], 'utf8')
    .replace(/^import .*$/gm, '').replace(/^export /gm, '');
const outcome = await new Function('Gio', 'GLib', 'Shell', 'St', 'Main', 'Scripting',
    `${script}\nreturn run();`)(Gio, GLib, Shell, {Widget, Label}, Main, Scripting)
    .then(() => null, error => error);
if (fault) {
    const report = errors.join('\n');
    const wanted = fault === 'banner-leaves'
        ? ['the mail normal banner left while 26-notify-collapsed was taken']
        : ['the mail critical notification was not listed',
            'GREF lock sources: [{"title":"Tuna Capture Mail","notifications":1',
            'GREF lock clients alive: unreadable', 'GREF lock shield locked: true',
            'GREF lock notification box visible: null', 'GREF lock failure frame: no frame'];
    const missing = wanted.filter(line => !report.includes(line));
    if (!outcome?.message.includes(wanted[0]) || missing.length)
        throw new Error(`${fault}: ${outcome?.message}; not reported: ${missing}\n${report}`);
    process.exit(0);
}
if (outcome)
    throw outcome;

const mail = ['Tuna Capture Mail', 'mail normal summary', 'mail critical summary'];
const expected = {
    '27-notify-lock': ['Tuna Capture Chat', '1', 'Tuna Capture Mail', '2'],
    '27b-notify-lock-details': ['Tuna Capture Chat', 'chat normal summary', ...mail],
    '27c-notify-lock-excluded': mail,
};
for (const [state, want] of Object.entries(expected)) {
    if (JSON.stringify(frames[state]) !== JSON.stringify(want))
        throw new Error(`${state} lists ${JSON.stringify(frames[state])}, not ${JSON.stringify(want)}`);
}
JS
node "$TMP/notify-order.mjs" "$ROOT/tests/gnome-reference/notifications.js"
for fault in banner-leaves no-second-mail; do
    FAULT="$fault" node "$TMP/notify-order.mjs" "$ROOT/tests/gnome-reference/notifications.js"
done
# Its two app identities, installed before GNOME Shell starts.
python3 -I "$ROOT/scripts/lib/tuna-notify-capture-client.py" apps "$TMP/notify-apps"
grep -Fxq 'Name=Tuna Capture Mail' "$TMP/notify-apps/tuna-capture-mail.desktop"
grep -Fxq 'Name=Tuna Capture Chat' "$TMP/notify-apps/tuna-capture-chat.desktop"
grep -Fq 'tuna-notify-capture-client.py apps /root/.local/share/applications' \
    "$ROOT/tests/gnome-reference/run.sh"

# Tuna Desktop's side of that pair: the --notifications-only capture against a
# fake session, its comparison (matching pair, missing side, privacy mismatch)
# and the workflow's wiring (#3278).
python3 "$ROOT/scripts/lib/tuna-notifications-capture-tests.py"

# --keyring-prompt runs its own script and needs its own marker (P-SY-19, #2673).
node --input-type=module --check <"$ROOT/tests/gnome-reference/keyring-prompt.js"
mkdir -p "$TMP/keyring-prompt"
TUNA_GREF_TEST_MODE=keyring-prompt TUNA_GREF_TEST_DIR="$TMP/keyring-prompt" \
    PODMAN="$TMP/podman" "$ROOT/scripts/tuna-gnome-reference" \
        --keyring-prompt --out "$TMP/out-keyring-prompt" >/dev/null 2>&1
grep -Fxq 'script GREF_SCRIPT=keyring-prompt.js' "$TMP/out-keyring-prompt/gnome-shell.log"
check_failure_log keyring-prompt-empty 'GREF keyring prompt error: 25-keyring-unlock.png is empty' --keyring-prompt

# Its comparison crops to GNOME's card and distils GNOME's dialog; a side
# without a frame, or a GNOME record without the dialog, fails.
keyring_states="25-keyring-unlock 25b-keyring-wrong 25c-keyring-new"
keyring_pair() {
    rm -rf "$TMP/keyring-pair"
    mkdir -p "$TMP/keyring-pair/gnome" "$TMP/keyring-pair/tuna"
    printf 'image fake\ngnome-shell-51\ngtk4-4\n' >"$TMP/keyring-pair/gnome/image.txt"
    for state in $keyring_states; do
        echo frame | tee "$TMP/keyring-pair/gnome/$state.png" >"$TMP/keyring-pair/tuna/$state.png"
        cat >"$TMP/keyring-pair/gnome/$state.json" <<'JSON'
[{"class":"modal-dialog prompt-dialog","rect":[410,241,459,318],"font":"Sans 11","fg":"#ffffffff","bg":"#36363aff"},
 {"class":"message-dialog-title","rect":[434,277,411,25],"text":"Title"},
 {"class":"message-dialog-description","rect":[434,320,411,38],"text":"Description"},
 {"class":"prompt-dialog-password-entry","rect":[484,376,311,43]},
 {"class":"prompt-dialog-error-label","rect":[434,431,411,33],"text":""},
 {"class":"modal-dialog-button","rect":[434,492,200,43],"text":"Cancel"},
 {"class":"modal-dialog-button","rect":[646,492,199,43],"text":"Unlock"},
 {"class":"modal-dialog-button","rect":[10,10,50,20],"text":"outside"}]
JSON
    done
}
keyring_compare() {
    GITHUB_STEP_SUMMARY="" TUNA_COMPARE_PYTHON="$TMP/fake-python" "$ROOT/scripts/lib/tuna-keyring-prompt-compare" \
        "$TMP/keyring-pair/gnome" "$TMP/keyring-pair/tuna" "$TMP/keyring-pair/out" 2>"$TMP/keyring-pair/stderr"
}
keyring_pair
[ "$(keyring_compare | grep -c '^compared .*:410,241,459,318$')" = 3 ]
[ "$(jq -c '[.gnome.packages, (.states | keys | length), (.states["25c-keyring-new"].buttons | map(.text)), .states["25-keyring-unlock"].entries[0].rect]' \
    "$TMP/keyring-pair/out/keyring-prompt-reference.json")" = \
    '[["image fake","gnome-shell-51"],3,["Cancel","Unlock"],[484,376,311,43]]' ]
: >"$TMP/keyring-pair/gnome/25b-keyring-wrong.png"
if keyring_compare >/dev/null; then echo 'expected an empty keyring frame to fail' >&2; exit 1; fi
grep -Fq '25b-keyring-wrong.png is missing or empty' "$TMP/keyring-pair/stderr"
keyring_pair
echo '[]' >"$TMP/keyring-pair/gnome/25c-keyring-new.json"
if keyring_compare >/dev/null; then echo 'expected a record without the keyring dialog to fail' >&2; exit 1; fi
grep -Fq '25c-keyring-new.json holds no complete keyring dialog' "$TMP/keyring-pair/stderr"

# Its client starts gnome-keyring-daemon without capabilities as root, and as
# it is otherwise.
mkdir -p "$TMP/keyring-client/bin"
for tool in id setpriv gnome-keyring-daemon gdbus secret-tool; do
    cat >"$TMP/keyring-client/bin/$tool" <<'STUB'
#!/bin/sh
case "${0##*/}" in
    id) echo "$FAKE_UID" ;;
    gdbus) echo '(true,)' ;;
    secret-tool) [ "$1" != lookup ] || echo stored-secret-1 ;;
    setpriv) echo "setpriv $1 $2" >>"$CLIENT_CALLS"; shift 2; exec "$@" ;;
    *) echo "daemon $1 $(cat)" >>"$CLIENT_CALLS" ;;
esac
STUB
    chmod +x "$TMP/keyring-client/bin/$tool"
done
keyring_client_calls() {
    rm -f "$TMP/keyring-client/calls"
    PATH="$TMP/keyring-client/bin:$PATH" FAKE_UID="$1" CLIENT_CALLS="$TMP/keyring-client/calls" \
        XDG_RUNTIME_DIR="$TMP/keyring-client" \
        "$ROOT/scripts/lib/tuna-keyring-prompt-client.sh" unlock "$TMP/keyring-client"
    cat "$TMP/keyring-client/calls"
}
[ "$(keyring_client_calls 0)" = 'setpriv --bounding-set=-all --inh-caps=-all
daemon --unlock login-pass-1' ]
[ "$(keyring_client_calls 1000)" = 'daemon --unlock login-pass-1' ]

# G-KEYRING-PROMPTER's size check takes either AT-SPI name of a button's role,
# and refuses another size.
# Usage: keyring_sizes ROLE CANCEL_WIDTH
keyring_sizes() {
    jq -n --arg role "$1" --argjson width "$2" '
        def node($role; $name; $bounds): {role: $role, name: $name, showing: true, bounds: $bounds};
        [node("label"; "Choose password for new keyring"; [434, 251, 411, 25]),
         node("password text"; "Password"; [484, 350, 311, 43]),
         node("password text"; "Confirm Password"; [484, 401, 311, 43]),
         node("label"; "Cancel"; [500, 530, 50, 18]),
         node($role; "Cancel"; [434, 517, $width, 43])]' >"$TMP/keyring-sizes.json"
    # shellcheck source=scripts/lib/tuna-keyring-prompter-proof.sh
    (. "$ROOT/scripts/lib/tuna-keyring-prompter-proof.sh" && keyring_has_gnome_sizes "$TMP/keyring-sizes.json")
}
keyring_sizes button 200
keyring_sizes 'push button' 200
if keyring_sizes 'push button' 180; then echo 'expected a narrow button to fail' >&2; exit 1; fi

# An Orca recording publishes what was said, and fails when it is incomplete.
# Usage: run_orca MODE GITHUB_ACTIONS (the log is $TMP/MODE/spoken.fixture)
run_orca() {
    TUNA_GREF_TEST_MODE="$1" TUNA_GREF_TEST_DIR="$TMP/$1" \
        GITHUB_ACTIONS="$2" GITHUB_STEP_SUMMARY="$TMP/$1.summary" \
        PODMAN="$TMP/podman" "$ROOT/scripts/tuna-gnome-reference" \
            --orca --out "$TMP/out-$1" >"$TMP/$1.stdout" 2>"$TMP/$1.stderr"
}
steps="overview dash-enter dash-first dash-second dash-close app-grid app-grid-close
    calendar calendar-tab calendar-tab-2 calendar-tab-3 calendar-tab-4 calendar-tab-5
    calendar-day calendar-arrow calendar-close group-switcher group-switcher-overview
    panel panel-next panel-leave
    search search-type search-next search-default search-clear search-close
    previews previews-first previews-next previews-back previews-up previews-close
    grid grid-first grid-next grid-up grid-close
    qs qs-next qs-next-2 qs-close
    switcher switcher-next switcher-release
    notify notify-focus notify-close
    run-dialog run-dialog-close
    logout-dialog logout-tab logout-tab-2 logout-close
    keyring-dialog keyring-tab keyring-tab-2 keyring-close
    mouse-off-activities mouse-off-window mouse-review-on mouse-activities mouse-window lock lock-prompt lock-type lock-leave"
mkdir -p "$TMP/orca-complete" "$TMP/orca-missing" "$TMP/orca-local"
{
    echo 'fake startup speech'
    for step in $steps; do
        printf '=== %s\n' "$step"
        case "$step" in
            dash-close) ;;
            calendar) printf '100%% fake\n::error::fake speech\n' ;;
            *) printf 'fake %s\n' "$step" ;;
        esac
    done
} >"$TMP/orca-complete/spoken.fixture"
cp "$TMP/orca-complete/spoken.fixture" "$TMP/orca-local/spoken.fixture"
sed '/^=== calendar-tab$/d' "$TMP/orca-complete/spoken.fixture" >"$TMP/orca-missing/spoken.fixture"

run_orca orca-complete true
for step in $steps; do
    grep -Fxq "=== $step" "$TMP/orca-complete.stdout"
    grep -Fxq "=== $step" "$TMP/orca-complete.summary"
    grep -Fxq "=== $step" "$TMP/out-orca-complete/spoken-report.txt"
done
for text in 'fake startup speech' 'fake overview' '(silent)' '::error::fake speech'; do
    grep -Fxq "  | $text" "$TMP/orca-complete.stdout"
done
grep -Fxq 'fake packages' "$TMP/orca-complete.stdout"
# Whether the overview was open at each step is in the job log too.
grep -Fxq 'GREF orca step overview overview.visible=false' "$TMP/orca-complete.stdout"
grep -Fxq 'fake packages' "$TMP/orca-complete.summary"
# Speech never reads as a workflow command (the runner skips leading spaces).
if grep -E '^[[:space:]]*::' "$TMP/orca-complete.stdout" | grep -v '^::notice title='; then
    echo 'a spoken line reads as a workflow command' >&2
    exit 1
fi
[ "$(grep -c '^::notice title=' "$TMP/orca-complete.stdout")" = 10 ] # GitHub shows ten a step
# A comma or colon ends a workflow command's property, cutting the title short.
if grep '^::notice ' "$TMP/orca-complete.stdout" | sed 's/^::notice title=//; s/::.*//' | grep '[,:]'; then
    echo 'a notice title holds a property separator' >&2
    exit 1
fi
grep -Fxq '::notice title=GNOME 51 Orca group switcher::=== group-switcher%0A  | fake group-switcher%0A=== group-switcher-overview%0A  | fake group-switcher-overview' \
    "$TMP/orca-complete.stdout"
grep -Fxq '::notice title=GNOME 51 Orca notification::=== notify%0A  | fake notify%0A=== notify-focus%0A  | fake notify-focus%0A=== notify-close%0A  | fake notify-close' \
    "$TMP/orca-complete.stdout"
grep -Fxq '::notice title=GNOME 51 Orca run and log out dialogs and lock screen::=== run-dialog%0A  | fake run-dialog%0A=== run-dialog-close%0A  | fake run-dialog-close%0A=== logout-dialog%0A  | fake logout-dialog%0A=== logout-tab%0A  | fake logout-tab%0A=== logout-tab-2%0A  | fake logout-tab-2%0A=== logout-close%0A  | fake logout-close%0A=== keyring-dialog%0A  | fake keyring-dialog%0A=== keyring-tab%0A  | fake keyring-tab%0A=== keyring-tab-2%0A  | fake keyring-tab-2%0A=== keyring-close%0A  | fake keyring-close%0A=== mouse-off-activities%0A  | fake mouse-off-activities%0A=== mouse-off-window%0A  | fake mouse-off-window%0A=== mouse-review-on%0A  | fake mouse-review-on%0A=== mouse-activities%0A  | fake mouse-activities%0A=== mouse-window%0A  | fake mouse-window%0A=== lock%0A  | fake lock%0A=== lock-prompt%0A  | fake lock-prompt%0A=== lock-type%0A  | fake lock-type%0A=== lock-leave%0A  | fake lock-leave' \
    "$TMP/orca-complete.stdout"
grep -Fxq '::notice title=GNOME 51 Orca calendar::=== calendar%0A  | 100%25 fake%0A  | ::error::fake speech%0A=== calendar-tab%0A  | fake calendar-tab%0A=== calendar-tab-2%0A  | fake calendar-tab-2%0A=== calendar-tab-3%0A  | fake calendar-tab-3%0A=== calendar-tab-4%0A  | fake calendar-tab-4%0A=== calendar-tab-5%0A  | fake calendar-tab-5%0A=== calendar-day%0A  | fake calendar-day%0A=== calendar-arrow%0A  | fake calendar-arrow%0A=== calendar-close%0A  | fake calendar-close' \
    "$TMP/orca-complete.stdout"
# Every step reaches exactly one notice.
for step in $steps; do
    [ "$(grep '^::notice ' "$TMP/orca-complete.stdout" | sed 's/::=== /%0A=== /; s/%0A/\n/g' | grep -Fxc "=== $step")" = 1 ]
done

run_orca orca-local ''
if grep -q '^::' "$TMP/orca-local.stdout"; then
    echo 'workflow commands printed outside GitHub Actions' >&2
    exit 1
fi

if run_orca orca-missing true; then
    echo 'expected a recording with a missing step to fail' >&2
    exit 1
fi
grep -Fq 'calendar-tab' "$TMP/orca-missing.stderr"
grep -Fq 'recording is incomplete' "$TMP/orca-missing.stderr"
grep -Fxq '  | fake group-switcher' "$TMP/orca-missing.stdout"
grep -Fxq '  | fake group-switcher' "$TMP/orca-missing.summary"

# run.sh gives orca.js alone the search's two apps and the longer time limit,
# and takes GNOME's portal backend from desktop-motion.js alone, before the
# session's bus starts.
# Runs its per-script part and its gnome-shell command with the container's
# paths moved under $TMP and the commands stubbed.
run_sh="$ROOT/tests/gnome-reference/run.sh"
mkdir -p "$TMP/run-sh-bin"
for command in gsettings gnome-shell; do
    printf '#!/bin/sh\n' >"$TMP/run-sh-bin/$command"
done
cat >"$TMP/run-sh-bin/dbus-run-session" <<'SH'
#!/bin/sh
ls "$RUN_SH_ROOT/services" >"$RUN_SH_ROOT/services-at-start"
shift
exec "$@"
SH
cat >"$TMP/run-sh-bin/timeout" <<'SH'
#!/bin/sh
echo "$1" >"$RUN_SH_ROOT/timeout"
SH
chmod +x "$TMP/run-sh-bin"/*
portal_service=org.freedesktop.impl.portal.desktop.gnome.service
for script in capture.js motion.js close-dialog.js pointer-a11y.js orca.js desktop-motion.js; do
    fake="$TMP/run-sh-$script"
    mkdir -p "$fake/root" "$fake/out" "$fake/tmp" "$fake/services"
    touch "$fake/services/$portal_service" "$fake/services/other.service"
    { echo 'set -eu'; sed -n '/^export GREF_SCRIPT=/,$p' "$run_sh"; } |
        sed -E "s#/(root|out|tmp)/#@FAKE@/\\1/#g; s#@FAKE@#$fake#g
            s#/usr/share/dbus-1/services/#$fake/services/#g
            s#/usr/libexec/at-spi-bus-launcher#true#" >"$fake/run.sh"
    RUN_SH_ROOT="$fake" GREF_SCRIPT="$script" PATH="$TMP/run-sh-bin:$PATH" sh "$fake/run.sh" >"$fake/log"
    apps="$(find "$fake/root" -name '*.desktop' -exec grep -h '^Name=' {} + | sort | tr '\n' ' ')"
    case "$script" in
        orca.js) want='600 Name=Grid Probe Name=Speech Probe ' ;;
        *) want='240 ' ;;
    esac
    if [ "$(cat "$fake/timeout") $apps" != "$want" ]; then
        echo "run.sh $script: got [$(cat "$fake/timeout") $apps], want [$want]" >&2
        exit 1
    fi
    case "$script" in
        desktop-motion.js) want='other.service ' ;;
        *) want="$portal_service other.service " ;;
    esac
    if [ "$(tr '\n' ' ' <"$fake/services-at-start")" != "$want" ]; then
        echo "run.sh $script: D-Bus services [$(tr '\n' ' ' <"$fake/services-at-start")], want [$want]" >&2
        exit 1
    fi
done
# The entries are the ones scripts/tuna-orca-speech-proof searches.
for app in "tuna-speech-probe:Speech Probe" "tuna-grid-probe:Grid Probe"; do
    grep -Fq "\"$app\"" "$ROOT/scripts/tuna-orca-speech-proof"
    printf '[Desktop Entry]\nType=Application\nName=%s\nExec=true\nIcon=utilities-terminal\n' "${app#*:}" |
        cmp - "$TMP/run-sh-orca.js/root/.local/share/applications/${app%%:*}.desktop"
done

# orca.js itself, in a fake shell: the keys each new step presses, and that a
# failure leaves neither Alt held nor a probe window open.
cat >"$TMP/orca-tests.mjs" <<'NODE'
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';

const source = readFileSync(process.argv[2], 'utf8')
    .replace(/^import .*;$/gm, '').replace(/^export /gm, '');

// failAt: the step whose mark throws. unmapped: a probe that never maps.
// shield: whether GNOME has a screen shield; prompts: whether Return raises
// the unlock prompt; cancels: whether Escape cancels it.
function load({failAt = null, unmapped = null, shield = true, prompts = true, cancels = true,
    logoutOpens = true, logoutCloses = true, keyringOpens = true, keyringCloses = true,
    reviewSticks = true, reloadKills = false} = {}) {
    let review = false, orca = true;
    const events = [], windows = [], running = new Set(), held = new Set(), steps = new Map(), pages = new Map();
    let keys = null;
    // UnlockDialog, as far as the script sees it. _fail shows the curtain.
    const dialog = {_promptBox: {}, _clock: {}, _authPrompt: null, _fail() {
        this._activePage = this._clock;
        events.push('curtain');
    }};
    dialog._activePage = dialog._clock;
    let onFailed = null, onCancelled = null;
    // EndSessionDialog, opened over D-Bus and closed by Escape.
    const endSessionDialog = {state: 'closed'};
    const up = () => dialog._activePage === dialog._promptBox;
    // GNOME's keyring prompt, raised by the real client and left with Escape.
    class Widget {
        mapped = true;
        constructor(style = null, children = []) { Object.assign(this, {style, children}); }
        has_style_class_name(name) { return this.style === name; }
        get_children() { return this.children; }
    }
    class Entry extends Widget {}
    const keyringDialog = new Widget('prompt-dialog', [new Entry()]);
    let keyring = false;
    const screenShield = {
        _dialog: dialog,
        lock: animate => {
            // Locking disables the shell's keyring component.
            keyring = false;
            events.push(`lock ${animate}`);
        },
        showDialog: () => events.push('show dialog'),
    };
    const raisePrompt = () => {
        dialog._activePage = dialog._promptBox;
        dialog._authPrompt = {
            setMessage() {},
            setQuestion: question => events.push(`question ${question}`),
        };
        // As GNOME 51's _ensureAuthPrompt(): both signals are bound to the
        // _fail of this moment, so reassigning it later changes nothing.
        onFailed = dialog._fail.bind(dialog);
        onCancelled = dialog._fail.bind(dialog);
        // The stubbed display manager fails the verification.
        onFailed();
    };
    const fakes = {
        Clutter: {
            InputDeviceType: {KEYBOARD_DEVICE: 'keyboard', POINTER_DEVICE: 'pointer'},
            KeyState: {PRESSED: '+', RELEASED: '-'},
            ...Object.fromEntries(['Super_L', 'Control_L', 'Alt_L', 'Shift_L', 'Tab', 'Escape', 'Left',
                'Right', 'Up', 'Down', 'Return', 'F2', ...'avnsprobetuk'].map(key => [`KEY_${key}`, key])),
        },
        Gio: {
            _promisify() {},
            DBusConnection: class {},
            DBusCallFlags: {NONE: 0},
            FileCreateFlags: {NONE: 0},
            SubprocessFlags: {NONE: 0, STDOUT_PIPE: 1},
            Settings: class {
                static sync() {}
                set_boolean(key, value) {
                    if (key !== 'enabled')
                        return;
                    review = value && reviewSticks;
                    events.push(`mouse review ${value}`);
                }
            },
            DBus: {session: {call: async (_name, _path, _iface, method, args) => {
                if (method === 'Open') {
                    if (!logoutOpens)
                        throw new Error('fake Open refusal');
                    endSessionDialog.state = 'opened';
                    events.push(`${_path} ${method} ${args.type} ${JSON.stringify(args.value)}`);
                }
                if (method === 'Notify')
                    keys.push(args.value);
                if (method === 'NameHasOwner')
                    return {deepUnpack: () => [orca]};
                return {deepUnpack: () => [method === 'GetConnectionUnixProcessID' ? 4321 : true]};
            }}},
            File: {new_for_path: () => ({append_to: () => ({
                write_all: bytes => {
                    const name = new TextDecoder().decode(bytes).match(/^=== (.*)\n$/)[1];
                    if (name === failAt)
                        throw new Error(`fake failure at ${name}`);
                    steps.set(name, keys = []);
                    pages.set(name, up() ? 'prompt' : 'curtain');
                },
                close() {},
            })})},
            Subprocess: {new: argv => {
                if (argv[0] === 'gsettings')
                    return {communicate_utf8: () => [true, `${review}\n`, '']};
                if (argv[2] === 'kill -HUP "$1"') {
                    events.push(`SIGHUP ${argv[4]}`);
                    orca = !reloadKills;
                    return {wait_check: () => true};
                }
                if (argv[0] === '/bin/sh') {
                    assert.deepEqual(argv,
                        ['/bin/sh', '/proof-lib/tuna-keyring-prompt-client.sh', 'unlock', '/fake/run']);
                    keyring = keyringOpens;
                    events.push('keyring client');
                    return {force_exit: () => events.push('keyring client exit')};
                }
                assert.deepEqual(argv.slice(0, 3),
                    ['/usr/bin/python3', '/proof-lib/tuna-orca-speech.py', 'window']);
                const title = argv[3];
                events.push(`open ${title}`);
                running.add(title);
                if (title !== unmapped)
                    windows.push(title);
                return {send_signal: signal => signal === 15 && running.delete(title)};
            }},
        },
        GLib: {
            getenv: () => null,
            get_monotonic_time: () => 0,
            get_user_runtime_dir: () => '/fake/run',
            Variant: class { constructor(type, value) { Object.assign(this, {type, value}); } },
        },
        Main: {overview: {visible: false, hide() {}}, screenShield: shield ? screenShield : null,
            endSessionDialog, panel: {statusArea: {activities: {
            get_transformed_position: () => [0, 0], get_size: () => [100, 32]}}}},
        ModalDialog: {State: {CLOSED: 'closed'}},
        St: {Widget, Entry},
        Scripting: {sleep: async () => {}, disableHelperAutoExit: async () => {}},
        global: {
            display: {focus_window: null},
            get_window_actors: () => windows.map(title => ({meta_window: {get_title: () => title,
                get_frame_rect: () => ({x: 400, y: 240, width: 480, height: 320})}})),
            stage: {mapped: true, height: 800, get_children: () => keyring ? [keyringDialog] : [], context: {get_backend: () => ({get_default_seat: () => ({create_virtual_device: () => ({
                notify_absolute_motion: (_time, x, y) => keys?.push(`@${x},${y}`),
                notify_keyval: (_time, key, state) => {
                    assert(key, 'an unknown key');
                    held[state === '+' ? 'add' : 'delete'](key);
                    keys?.push(`${state}${key}`);
                    if (state !== '-')
                        return;
                    if (key === 'Return' && prompts)
                        raisePrompt();
                    else if (key === 'Escape' && endSessionDialog.state === 'opened') {
                        if (logoutCloses)
                            endSessionDialog.state = 'closed';
                    } else if (key === 'Escape' && keyring) {
                        if (keyringCloses)
                            keyring = false;
                    } else if (key === 'Escape') {
                        if (up() && cancels)
                            onCancelled();
                    } else if (up()) {
                        onFailed();
                    }
                },
            })})})}},
        },
        print: line => events.push(line),
    };
    const run = new Function(...Object.keys(fakes),
        `"use strict";\n${source}\nreturn run;`)(...Object.values(fakes));
    return {run, events, running, held, steps, pages, up};
}

const tap = key => `+${key} -${key}`;
const combo = (modifier, key) => `+${modifier} ${tap(key)} -${modifier}`;
const tests = {
    async 'the added steps press the keys of the speech proof'() {
        const fake = load();
        await fake.run();
        const pressed = Object.fromEntries([...fake.steps].map(([name, keys]) => [name, keys.join(' ')]));
        const want = {
            'panel': '+Control_L +Alt_L +Tab -Tab -Alt_L -Control_L',
            'panel-next': tap('Right'), 'panel-leave': tap('Escape'),
            'search': tap('Super_L'), 'search-type': [...'probe'].map(tap).join(' '),
            'search-next': tap('Tab'), 'search-default': combo('Shift_L', 'Tab'),
            'search-clear': tap('Escape'), 'search-close': tap('Escape'),
            'previews': tap('Super_L'), 'previews-first': tap('Tab'), 'previews-next': tap('Right'),
            'previews-back': tap('Left'), 'previews-up': tap('Up'), 'previews-close': tap('Escape'),
            'grid': combo('Super_L', 'a'), 'grid-first': tap('Tab'), 'grid-next': tap('Right'),
            'grid-up': tap('Up'), 'grid-close': tap('Escape'),
            'qs': combo('Super_L', 's'), 'qs-next': tap('Tab'), 'qs-next-2': tap('Tab'),
            'qs-close': tap('Escape'),
            'switcher': `+Alt_L ${tap('Tab')}`, 'switcher-next': tap('Tab'), 'switcher-release': '-Alt_L',
            'notify': 'Tuna Proof,0,,Build finished,All tests passed,,[object Object],-1',
            'notify-focus': combo('Super_L', 'n'), 'notify-close': tap('Escape'),
        };
        assert.deepEqual(Object.fromEntries(Object.keys(want).map(name => [name, pressed[name]])), want);
        assert.equal(fake.events.at(-1), 'GREF orca done');
    },
    async 'the Log Out dialog is opened, walked with Tab and left with Escape'() {
        const fake = load();
        await fake.run();
        const pressed = [...fake.steps]
            .filter(([name]) => name.startsWith('logout-'))
            .map(([name, keys]) => [name, keys.join(' ')]);
        assert.deepEqual(pressed, [
            ['logout-dialog', ''], ['logout-tab', tap('Tab')], ['logout-tab-2', tap('Tab')],
            ['logout-close', tap('Escape')],
        ]);
        // Type 0 is Log Out; gnome-session gives it 60 seconds.
        assert(fake.events.includes(
            '/org/gnome/SessionManager/EndSessionDialog Open (uuuao) [0,0,60,[]]'));
    },
    async 'a Log Out dialog that does not open or close is named'() {
        const refused = load({logoutOpens: false});
        await assert.rejects(refused.run(), {message: 'fake Open refusal'});
        assert(refused.steps.has('run-dialog-close') && !refused.steps.has('logout-tab'));
        const stuck = load({logoutCloses: false});
        await assert.rejects(stuck.run(), {message: 'Escape left the Log Out dialog up'});
        assert(!stuck.steps.has('lock'));
    },
    async 'the run dialog, Log Out and the lock screen come last'() {
        const fake = load();
        await fake.run();
        const pressed = [...fake.steps].filter(([name]) => !name.startsWith('mouse-')).slice(-14)
            // The park before mouse review is logged under keyring-close.
            .map(([name, keys]) => [name, keys.filter(k => !k.startsWith('@')).join(' ')]);
        assert.deepEqual(pressed, [
            ['run-dialog', combo('Alt_L', 'F2')], ['run-dialog-close', tap('Escape')],
            ['logout-dialog', ''], ['logout-tab', tap('Tab')], ['logout-tab-2', tap('Tab')],
            ['logout-close', tap('Escape')],
            ['keyring-dialog', ''], ['keyring-tab', tap('Tab')], ['keyring-tab-2', tap('Tab')],
            ['keyring-close', tap('Escape')],
            ['lock', ''], ['lock-prompt', tap('Return')],
            ['lock-type', [...'tunaspeak'].map(tap).join(' ')], ['lock-leave', tap('Escape')],
        ]);
        assert(fake.events.includes('lock false'));
        assert(fake.events.includes('question Password'));
    },
    async 'a keyring failure still records the lock screen, then fails the run'() {
        for (const [options, message] of [
            [{keyringOpens: false}, 'no keyring dialog with a password entry in 30 s'],
            [{keyringCloses: false}, 'Escape left the keyring dialog up'],
        ]) {
            const fake = load(options);
            await assert.rejects(fake.run(), {message});
            assert(fake.steps.has('lock-leave'), message);
            assert(fake.events.includes('keyring client exit'), message);
            assert(!fake.events.includes('GREF orca done'), message);
        }
    },
    async 'mouse review moves onto both targets off then on, and ends switched off'() {
        const fake = load();
        await fake.run();
        const moved = [...fake.steps].filter(([name]) => name.startsWith('mouse-'))
            // The park before the next step is logged under the step before it.
            .map(([name, keys]) => [name, keys.filter(k => k !== '@10,400').join(' ')]);
        assert.deepEqual(moved, [
            ['mouse-off-activities', '@50,16'], ['mouse-off-window', '@640,400'],
            ['mouse-review-on', ''],
            ['mouse-activities', '@50,16'], ['mouse-window', '@640,400'],
        ]);
        assert.deepEqual(fake.events.filter(e => /^(mouse review|SIGHUP)/.test(e)),
            ['mouse review false', 'mouse review true', 'SIGHUP 4321', 'mouse review false']);
        assert.equal(fake.steps.get('mouse-window').at(-1), '@10,400');
        assert.equal(fake.running.size, 0);
    },
    async 'a mouse review failure still records the lock screen, then fails the run'() {
        for (const [options, message] of [
            [{unmapped: 'Gamma'}, 'probe window Gamma never mapped'],
            [{reviewSticks: false}, "mouse review reads 'false' after setting it to true"],
            [{reloadKills: true}, 'Orca is gone from the session bus'],
        ]) {
            const fake = load(options);
            await assert.rejects(fake.run(), {message});
            assert(fake.steps.has('lock-leave'), message);
            assert(fake.events.includes(`GREF orca mouse review error: ${message}`), message);
            assert.equal(fake.running.size, 0, message);
            assert(!fake.events.includes('GREF orca done'), message);
        }
    },
    async 'the prompt outlives the stubbed failure until Escape leaves it'() {
        const fake = load();
        await fake.run();
        // The page each step starts on, and the one the run ends on.
        assert.equal(fake.pages.get('lock-type'), 'prompt');
        assert.equal(fake.pages.get('lock-leave'), 'prompt');
        assert(!fake.up(), 'lock-leave never reached the curtain');
        assert.equal(fake.events.filter(e => e === 'curtain').length, 1);
    },
    async 'an Escape that leaves the prompt up is named'() {
        const fake = load({cancels: false});
        await assert.rejects(fake.run(), {message: 'Escape left the unlock prompt up'});
        assert(!fake.events.includes('GREF orca done'));
    },
    async 'no screen shield or no prompt is named'() {
        const bare = load({shield: false});
        await assert.rejects(bare.run(), {message: 'no screen shield to lock'});
        assert(!bare.steps.has('lock-prompt'));
        const silent = load({prompts: false});
        await assert.rejects(silent.run(), {message: 'Return raised no unlock prompt'});
        assert(!silent.steps.has('lock-type'));
    },
    async 'Alpha then Beta open between the group switcher and the top bar, and close at the end'() {
        const fake = load();
        await fake.run();
        assert.deepEqual(fake.events.map(e => e.replace(/^GREF orca step (\S+) .*/, '$1'))
            .filter((e, i, all) => i > all.indexOf('group-switcher')).slice(0, 4),
            ['group-switcher-overview', 'open Alpha', 'open Beta', 'panel']);
        assert.equal(fake.running.size, 0);
    },
    async 'a failure releases Alt and closes the windows'() {
        for (const failAt of ['switcher-next', 'switcher-release', 'notify']) {
            const fake = load({failAt});
            await assert.rejects(fake.run(), {message: `fake failure at ${failAt}`});
            assert.deepEqual([...fake.held], [], failAt);
            assert.equal(fake.running.size, 0, failAt);
            assert(!fake.events.includes('GREF orca done'));
        }
    },
    async 'a window that never maps is named'() {
        const fake = load({unmapped: 'Beta'});
        await assert.rejects(fake.run(), {message: 'probe window Beta never mapped'});
        assert.equal(fake.running.size, 0);
        assert(!fake.steps.has('panel'));
    },
};
let failed = 0;
for (const [name, test] of Object.entries(tests)) {
    try {
        await test();
    } catch (error) {
        failed++;
        console.error(`FAIL orca.js: ${name}\n${error.stack}`);
    }
}
process.exitCode = failed ? 1 : 0;
NODE
node "$TMP/orca-tests.mjs" "$ROOT/tests/gnome-reference/orca.js"

# Tuna Desktop's side of the close-dialog pair (P-WM-11, #1035): the script's
# own helpers against a stubbed xdotool and a compositor state file.
cd_bin="$TMP/close-dialog-bin"
mkdir -p "$cd_bin"
cat >"$cd_bin/xdotool" <<'STUB'
#!/usr/bin/env bash
# Logs each call. Escape closes the overview on its CD_ESCAPE_WORKS-th press,
# Super_L toggles it if CD_SUPER_WORKS=1, and the dialog's layer appears after
# CD_DIALOG_MOVES pointer moves (0: never).
set -eu
printf '%s\n' "$*" >>"$CD_DIR/xdotool.log"
edit() { jq "$1" "$TUNA_COMPOSITOR_STATE" >"$CD_DIR/state.tmp" && mv "$CD_DIR/state.tmp" "$TUNA_COMPOSITOR_STATE"; }
count() { grep -c "^$1" "$CD_DIR/xdotool.log" || true; }
case "$*" in
    'key Escape') [ "$(count 'key Escape')" != "$CD_ESCAPE_WORKS" ] || edit '.overview_open = false' ;;
    'key Super_L') [ "$CD_SUPER_WORKS" != 1 ] || edit '.overview_open |= not' ;;
    mousemove*) [ "$(count mousemove)" != "$CD_DIALOG_MOVES" ] || edit '.layers += [{"namespace":"tuna-close-dialog"}]' ;;
esac
STUB
printf '#!/bin/sh\nfor out; do :; done\necho frame >"$out"\n' >"$cd_bin/scrot"
chmod +x "$cd_bin/xdotool" "$cd_bin/scrot"
cat >"$cd_bin/run" <<'RUN'
# Usage: run STATEMENTS, as scripts/tuna-parity-capture would after its setup.
set -eu
OUT="$CD_DIR/out" WID=7 HUNG_PID=""
cleanup() {
    if [ -n "$HUNG_PID" ]; then
        kill -CONT "$HUNG_PID" 2>/dev/null || true
        kill -KILL "$HUNG_PID" 2>/dev/null || true
    fi
    echo cleaned >"$CD_DIR/cleaned"
}
. "$CD_LIB"
CLOSE_DIALOG_WAIT=${CD_WAIT:-20} CLOSE_DIALOG_KEY_WAIT=1 CLOSE_DIALOG_STARTUP_WAIT=1
trap 'close_dialog_exit $?' EXIT
eval "$1"
RUN

# Usage: close_dialog_case NAME EXPECTED_STATUS OVERVIEW_OPEN STATEMENTS
# (CD_* from the environment).
close_dialog_case() {
    export CD_DIR="$TMP/cd-$1"
    mkdir -p "$CD_DIR/out"
    : >"$CD_DIR/xdotool.log"
    if [ "$3" != none ]; then
        printf '{"overview_open":%s,"focused_app_id":null,"focused_rect":null,"windows":%s,"layers":%s}\n' \
            "$3" "${CD_WINDOWS:-[]}" "${CD_LAYERS:-[]}" >"$CD_DIR/out/compositor-state.json"
    fi
    for n in $(seq 70); do echo "nested line $n"; done >"$CD_DIR/out/nested.log"
    got=0
    CD_LIB="$ROOT/scripts/lib/tuna-parity-close-dialog.sh" \
        CD_ESCAPE_WORKS="${CD_ESCAPE_WORKS:-1}" CD_SUPER_WORKS="${CD_SUPER_WORKS:-0}" \
        CD_DIALOG_MOVES="${CD_DIALOG_MOVES:-0}" CD_WAIT="${CD_WAIT:-20}" \
        TUNA_COMPOSITOR_STATE="$CD_DIR/out/compositor-state.json" \
        GITHUB_ACTIONS="${CD_ACTIONS-true}" PATH="$cd_bin:$PATH" \
        sh "$cd_bin/run" "$4" >"$CD_DIR/log" 2>&1 || got=$?
    if [ "$got" != "$2" ]; then
        echo "close-dialog $1: exit $got, expected $2" >&2
        cat "$CD_DIR/log" >&2
        exit 1
    fi
    [ -f "$CD_DIR/cleaned" ] || { echo "close-dialog $1: cleanup did not run" >&2; exit 1; }
}
keys() { grep '^key ' "$CD_DIR/xdotool.log" | sort | uniq -c | awk '{print $3 "=" $1}' | paste -sd' '; }
expect() { [ "$1" = "$2" ] || { printf 'close-dialog: expected %s, got %s\n' "$2" "$1" >&2; exit 1; }; }

# An Escape the overview misses is sent again, to the refocused window.
CD_ESCAPE_WORKS=3 close_dialog_case retry 0 true close_dialog_close_overview
expect "$(keys)" 'Escape=3'
expect "$(grep -c '^windowfocus --sync 7' "$CD_DIR/xdotool.log")" 2
# An overview that is already closed gets no key: Super would open it.
close_dialog_case closed 0 false close_dialog_close_overview
expect "$(keys)" ''
# Super_L is the fallback, once.
CD_ESCAPE_WORKS=0 CD_SUPER_WORKS=1 close_dialog_case super 0 true close_dialog_close_overview
expect "$(keys)" 'Escape=4 Super_L=1'
expect "$(jq .overview_open "$CD_DIR/out/compositor-state.json")" false

# A failure prints the logs, the state and one annotation naming the cause,
# last, and keeps its exit status.
CD_ESCAPE_WORKS=0 close_dialog_case stuck 1 true \
    'close_dialog_close_overview; echo "::error::from the app" >"$OUT/window-Hung.log"; close_dialog_fail "100% stuck"'
cause='100% stuck (overview_open=true focused_app_id=null windows=0 layers=none)'
expect "$(tail -n 2 "$CD_DIR/log" | head -n 1)" "tuna-parity-capture: $cause"
expect "$(grep '^::' "$CD_DIR/log")" "::error title=tuna-parity-capture::${cause/\%/%25}"
grep -Fxq '  | nested line 11' "$CD_DIR/log"
! grep -Fxq '  | nested line 10' "$CD_DIR/log" || exit 1
grep -Fxq '  | ::error::from the app' "$CD_DIR/log"
grep -Fq '"overview_open":true' "$CD_DIR/log"
[ -s "$CD_DIR/out/close-dialog-failure.png" ]

# Outside GitHub Actions the cause is the last line; no state is no obstacle.
CD_ACTIONS='' close_dialog_case no-state 1 none close_dialog_close_overview
expect "$(tail -n 1 "$CD_DIR/log")" 'tuna-parity-capture: the compositor never wrote its state (overview_open=unknown focused_app_id=unknown windows=unknown layers=unknown)'
if grep -q '^::' "$CD_DIR/log"; then echo 'annotation outside GitHub Actions' >&2; exit 1; fi

# A command that fails on its own is named by its step, with its status.
close_dialog_case unexpected 3 false 'CLOSE_DIALOG_STEP="taking the frame"; (exit 3)'
grep -Fq '::taking the frame failed with exit status 3 (' "$CD_DIR/log"

# A Hung window whose process is gone fails at once, not after the bound.
SECONDS=0
close_dialog_case exited 1 false '(exit 9) & HUNG_PID=$!; close_dialog_wait_focus'
[ "$SECONDS" -lt 10 ]
grep -Fq "::the Hung window's process exited with status 9 before the window took focus (" "$CD_DIR/log"
CD_WAIT=1 CD_WINDOWS='[{"app_id":"tuna-test-hung","rect":[1,2,3,4]}]' close_dialog_case unfocused 1 false \
    'sleep 60 & HUNG_PID=$!; echo $! >"$CD_DIR/pid"; kill -STOP $!; close_dialog_wait_focus'
grep -Fq '::the Hung window is mapped but never took focus (overview_open=false focused_app_id=null windows=1 layers=none)' "$CD_DIR/log"
# The stopped client is gone (or a zombie its new parent has yet to reap).
state="$(sed 's/.*) //; s/ .*//' "/proc/$(cat "$CD_DIR/pid")/stat" 2>/dev/null || true)"
case "$state" in ''|Z|X) ;; *) echo "the stopped client survived: $state" >&2; exit 1 ;; esac

# The pointer keeps moving until the dialog appears, or the bound expires.
CD_DIALOG_MOVES=5 close_dialog_case dialog 0 false 'close_dialog_provoke 100 200'
expect "$(grep -c '^mousemove --window 7 1[0-9]* 200$' "$CD_DIR/xdotool.log")" 5
CD_WAIT=2 close_dialog_case no-dialog 1 false 'close_dialog_provoke 100 200'
grep -Fq '::no close dialog for the stopped window (' "$CD_DIR/log"

# The welcome dialog covers the output and takes the pointer motion: its layer
# fails the run at once, and the annotation lists every layer.
CD_LAYERS='[{"namespace":"tuna-panel"},{"namespace":"tuna-welcome"}]' \
    close_dialog_case welcome 1 false close_dialog_check_welcome
grep -Fxq '::error title=tuna-parity-capture::the welcome dialog is open and would cover the Hung window (overview_open=false focused_app_id=null windows=0 layers=tuna-panel,tuna-welcome)' "$CD_DIR/log"
CD_LAYERS='[{"namespace":"tuna-panel"}]' close_dialog_case no-welcome 0 false close_dialog_check_welcome

# The script itself, failing before it has a session: nothing an earlier run
# left passes for this one's, and the other modes leave the directory alone.
stale_bin="$TMP/stale-bin"
mkdir -p "$stale_bin"
cat >"$stale_bin/mkdir" <<'STUB'
#!/bin/sh
# Fails for the private runtime directory, the script's first setup step.
[ "$1" != -m ] || exit 4
PATH="${PATH#*:}"
exec mkdir "$@"
STUB
chmod +x "$stale_bin/mkdir"
stale_keyring="25-keyring-unlock.a11y.json 25-keyring-unlock.png 25b-keyring-wrong.json 25c-keyring-new.png keyring-client.log"
stale_files="24-close-dialog.json 24-close-dialog.png close-dialog-failure.png compositor-state.json nested.log window-Hung.log"
# Usage: stale_run MODE: which stale files a failed run in MODE keeps.
stale_run() {
    stale_out="$TMP/stale$1"
    mkdir -p "$stale_out"
    for file in $stale_files; do echo stale >"$stale_out/$file"; done
    got=0
    TUNA_PARITY_PRIVATE_BUS=1 GITHUB_ACTIONS=true PATH="$stale_bin:$cd_bin:$PATH" \
        "$ROOT/scripts/tuna-parity-capture" "$1" --out "$stale_out" >"$stale_out.stdout" 2>"$stale_out.stderr" || got=$?
    expect "$got" 4
    (cd "$stale_out" && grep -lx stale -- * || true) | paste -sd' '
}
expect "$(stale_run --close-dialog-only)" ''
expect "$(grep '^::' "$TMP/stale--close-dialog-only.stderr")" \
    '::error title=tuna-parity-capture::setting up the session failed with exit status 4 (overview_open=unknown focused_app_id=unknown windows=unknown layers=unknown)'
# The failed run's own screenshot is the only frame left.
expect "$(cd "$TMP/stale--close-dialog-only" && echo *)" close-dialog-failure.png
expect "$(stale_run --workspace-insertion-only)" "$stale_files"
stale_files="$stale_keyring nested.log"
expect "$(stale_run --keyring-prompt-only)" ''

# The script runs these in its --close-dialog-only path, and only there but for
# the overview's close, which --keyring-prompt-only shares.
for call in close_dialog_close_overview close_dialog_check_welcome close_dialog_wait_focus 'close_dialog_provoke '; do
    [ "$(sed -n '/^if \[ "\$CLOSE_DIALOG_ONLY" = 1 \]; then$/,/^fi$/p' "$ROOT/scripts/tuna-parity-capture" | grep -c "^    $call")" = 1 ]
    calls=1
    [ "$call" != close_dialog_close_overview ] || calls=2
    [ "$(grep -c "$call" "$ROOT/scripts/tuna-parity-capture")" = "$calls" ]
done
# Usage: capture_line PATTERN: the line of the script's one match.
capture_line() {
    capture_match="$(grep -n -- "$1" "$ROOT/scripts/tuna-parity-capture" | cut -d: -f1)"
    case "$capture_match" in
        ''|*[!0-9]*) echo "tuna-parity-capture: expected one line matching $1" >&2; exit 1 ;;
    esac
    echo "$capture_match"
}
# Every mode marks the welcome dialog as shown before the session starts, and
# the check comes between the overview's close and the Hung window.
welcome_line="$(capture_line "^tuna_gsettings_set org.gnome.shell welcome-dialog-last-shown-version \"'99999'\"\$")"
compositor_line="$(capture_line "^\"\$BIN_DIR/tuna-compositor\" ")"
[ "$welcome_line" -lt "$compositor_line" ]
closed_line="$(capture_line '"the startup overview did not close"$')"
check_line="$(capture_line '^    close_dialog_check_welcome$')"
hung_line="$(capture_line 'tuna-test-window.py" Hung ')"
[ "$closed_line" -lt "$check_line" ]
[ "$check_line" -lt "$hung_line" ]

python3 "$ROOT/scripts/lib/tuna-workspace-motion-reference-tests.py"
python3 "$ROOT/scripts/lib/tuna-swipe-motion-reference-tests.py"
python3 "$ROOT/scripts/lib/tuna-desktop-motion-reference-tests.py"
python3 "$ROOT/scripts/lib/tuna-transient-motion-reference-tests.py"
python3 "$ROOT/scripts/lib/tuna-popup-motion-reference-tests.py"
python3 "$ROOT/scripts/lib/tuna-message-motion-reference-tests.py"
python3 "$ROOT/scripts/lib/tuna-shield-motion-reference-tests.py"
python3 "$ROOT/scripts/lib/tuna-overview-transitions-reference-tests.py"
python3 "$ROOT/scripts/lib/tuna-overview-thumbnails-reference-tests.py"
python3 "$ROOT/scripts/lib/tuna-overview-drag-reference-tests.py"
python3 "$ROOT/scripts/lib/tuna-overview-dash-reference-tests.py"
python3 "$ROOT/scripts/lib/tuna-overview-hover-panel-reference-tests.py"
python3 "$ROOT/scripts/lib/tuna-pointer-a11y-reference-tests.py"
python3 "$ROOT/scripts/lib/tuna-ibus-candidates-reference-tests.py"
python3 "$ROOT/scripts/lib/tuna-settings-scenes-reference-tests.py"

echo 'tuna-gnome-reference tests: passed'
