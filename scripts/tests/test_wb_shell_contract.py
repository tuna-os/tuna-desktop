#!/usr/bin/env python3
"""Structural contract for the WB shell proof's frozen-clock discipline.

Bracketed captures (owned-interior/verify) require identical typed
manual-clock samples, and real time reports animation_clock_ms null:
every direct bracketed capture site must run under a frozen clock (an
anim_clock freeze with no intervening clock-file removal), and every
freeze must be observed manual before its capture. Ramp/stepped
captures inherit their gate freeze via wb_step_ramp (unchanged) and
are out of scope here. Fail guards must use explicit if blocks: an
`A && B || fail` chain trips CI shellcheck SC2015.
"""
import json
import re
import shutil
import subprocess
import tempfile
import threading
import time
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PROOF = ROOT / 'scripts' / 'tuna-gtk-shell-proof'

def proof_text():
    # tuna-gtk-shell-proof is split into parts it sources in place; read
    # the whole logical script.
    return ''.join((ROOT / p).read_text() for p in (
        'scripts/tuna-gtk-shell-proof',
        'scripts/lib/tuna-gtk-shell-proof-part-1.sh',
        'scripts/lib/tuna-gtk-shell-proof-part-2.sh',
        'scripts/lib/tuna-gtk-shell-proof-part-3.sh',
        'scripts/lib/tuna-gtk-shell-proof-part-4.sh'))


BRACKETED = ['gray-baseline', 'fade-baseline', 'both-baseline',
             'reset-baseline', 'take-fade-baseline', 'take-fade-settled']

RM_CLOCK = 'rm -f "$TUNA_ANIMATION_CLOCK"'


class FrozenClockOrder(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.lines = proof_text().splitlines()

    def capture_index(self, label):
        found = [i for i, line in enumerate(self.lines)
                 if re.match(r'\s*wb_capture\s+%s\s*$' % label, line)]
        self.assertEqual(len(found), 1, f'{label}: capture site not unique')
        return found[0]

    def nearest_clock_op(self, index):
        # Gate-scoped: a freeze only counts inside the capture's own
        # gate (function bodies above the gate do not execute in order).
        for i in range(index - 1, -1, -1):
            stripped = self.lines[i].strip()
            if re.match(r'anim_clock\s', stripped):
                return ('freeze', i)
            if RM_CLOCK in stripped:
                return ('remove', i)
            if re.match(r'wb_gate_begin\b', stripped):
                return ('gate-start', i)
        return (None, -1)

    def test_bracketed_captures_run_frozen(self):
        for label in BRACKETED:
            with self.subTest(label=label):
                idx = self.capture_index(label)
                op, at = self.nearest_clock_op(idx)
                self.assertEqual(
                    op, 'freeze',
                    f'{label}: nearest clock op is {op} (line {at + 1}); '
                    f'want a freeze with no intervening clock removal')

    def test_freeze_observed_manual_before_capture(self):
        for label in BRACKETED:
            with self.subTest(label=label):
                idx = self.capture_index(label)
                op, at = self.nearest_clock_op(idx)
                self.assertEqual(op, 'freeze')
                window = self.lines[at:idx]
                self.assertTrue(
                    any("cstate '.animation_clock_manual'" in line
                        for line in window),
                    f'{label}: freeze at line {at + 1} never observed manual')


class FailChainShape(unittest.TestCase):
    def test_no_and_or_fail_chains(self):
        text = proof_text()
        # Join shell continuations into logical lines, keeping any
        # list operator: a line ending in && or || continues below.
        logical = re.sub(r'\\\n[ \t]*', '', text)
        logical = re.sub(r'(\|\||&&)\n[ \t]*', r'\1 ', logical)
        bad = []
        for line in logical.splitlines():
            # Single-quoted operators are not shell lists (awk/jq
            # programs); strip per line so stray apostrophes cannot
            # pair across lines.
            code = re.sub(r"'[^'\n]*'", "''", line)
            # One and-or list only: no separator may intervene.
            if re.search(r'&&[^;\n]*\|\|[^;\n]*\bfail\b', code):
                bad.append(line.strip())
        self.assertEqual(bad, [])


class FadeSettleFilter(unittest.TestCase):
    """The take-fade settle filter must admit the actual f32 0.6 bytes.

    The compositor stores effects as f32, so settled brightness
    serializes as 0.6000000238418579; CI 38399013279 proved exact f64
    equality rejects the settled frame forever (animating false, both
    jobs). The filter below is extracted from the proof itself, not
    copied, and must still reject genuinely unsettled values.
    """
    F32_06 = 0.6000000238418579

    @classmethod
    def setUpClass(cls):
        jq = shutil.which('jq')
        assert jq is not None, 'jq is required (GitHub ubuntu runners ship it)'
        cls.jq = jq
        match = re.search(r"cstate '([^']+)' \"fade settled\"",
                          proof_text())
        assert match is not None, 'fade-settled cstate line went missing'
        cls.filt = match.group(1)

    _MISSING = object()

    def run_filter(self, brightness, animating=False):
        effects = {'brightness': brightness}
        if animating is not self._MISSING:
            effects['animating'] = animating
        with tempfile.NamedTemporaryFile('w', suffix='.json',
                                         delete=True) as tmp:
            json.dump({'wellbeing_effects': effects}, tmp)
            tmp.flush()
            proc = subprocess.run([self.jq, '-e', self.filt, tmp.name],
                                  capture_output=True, text=True, timeout=60)
        return proc.returncode

    def test_settled_f32_admitted(self):
        self.assertEqual(self.run_filter(self.F32_06, animating=False), 0)

    def test_exact_f64_admitted(self):
        self.assertEqual(self.run_filter(0.6, animating=False), 0)

    def test_live_ramp_rejected(self):
        for value in (0.9, 0.7, 0.61, 0.59, 1.0):
            with self.subTest(brightness=value):
                self.assertNotEqual(
                    self.run_filter(value, animating=False), 0)

    def test_running_ramp_at_target_rejected(self):
        for value in (self.F32_06, 0.6):
            with self.subTest(brightness=value):
                self.assertNotEqual(
                    self.run_filter(value, animating=True), 0)

    def test_missing_animating_rejected(self):
        for value in (self.F32_06, 0.6):
            with self.subTest(brightness=value):
                self.assertNotEqual(
                    self.run_filter(value, animating=self._MISSING), 0)


class LiveActionCapture(unittest.TestCase):
    def test_actual_capture_clock_filter_refuses_live_missing_and_untyped_values(self):
        match = re.search(r"cstate '([^']+)' \"manual capture clock\"", proof_text())
        self.assertIsNotNone(match)
        good = {'animation_clock_manual': True, 'animation_clock_ms': 42}
        cases = [(good, True)]
        for key, value in [('animation_clock_manual', False), ('animation_clock_manual', 'true'),
                           ('animation_clock_ms', None), ('animation_clock_ms', True),
                           ('animation_clock_ms', '42'), ('animation_clock_ms', -1),
                           ('animation_clock_ms', 42.5)]:
            cases.append((dict(good, **{key: value}), False))
        cases.append(({'animation_clock_manual': True}, False))
        for value, accepted in cases:
            with self.subTest(value=value):
                proc = subprocess.run(['jq', '-e', match.group(1)],
                                      input=json.dumps(value), capture_output=True,
                                      text=True, timeout=5)
                self.assertEqual(proc.returncode == 0, accepted, proc.stderr)

    def test_live_action_sites_use_the_bracketed_capture(self):
        source = proof_text()
        for label in ('delay-redue', 'skip-redue', 'negative-baseline'):
            self.assertEqual(source.count('wb_capture_after_live_action ' + label), 1)
            self.assertNotRegex(source, re.compile(r'^wb_capture\s+' + re.escape(label) + r'\s*$', re.MULTILINE),
                                'unfrozen live-action capture')
        capture = source.split('wb_capture() {', 1)[1].split('\n}', 1)[0]
        self.assertLess(capture.index('"manual capture clock"'), capture.index('scrot'))
        self.assertIn('(.animation_clock_ms | floor)', capture)

    def test_actual_shell_wrapper_freezes_captures_and_restores(self):
        source = proof_text()
        match = re.search(r'^wb_capture_after_live_action\(\) \{\n.*?^\}',
                          source, re.MULTILINE | re.DOTALL)
        self.assertIsNotNone(match)
        script = r'''set -eu
TUNA_ANIMATION_CLOCK="$1"
WB_GATE=TEST
anim_clock() { printf '%s\n' "$1" > "$TUNA_ANIMATION_CLOCK"; printf 'freeze\n'; }
cstate() {
    case "$2" in
        "frozen capture clock") test -f "$TUNA_ANIMATION_CLOCK" ;;
        "real clock") test ! -e "$TUNA_ANIMATION_CLOCK" ;;
        *) return 2 ;;
    esac
}
wb_capture() { test -f "$TUNA_ANIMATION_CLOCK"; printf 'capture:%s\n' "$1"; }
fail() { exit 7; }
''' + match.group(0) + '\nwb_capture_after_live_action delay-redue\ntest ! -e "$TUNA_ANIMATION_CLOCK"\nprintf "restored\\n"\n'
        with tempfile.TemporaryDirectory() as directory:
            proc = subprocess.run(['bash', '-c', script, 'capture-test',
                                   str(Path(directory) / 'clock')],
                                  capture_output=True, text=True, timeout=5)
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertEqual(proc.stdout.splitlines(), ['freeze', 'capture:delay-redue', 'restored'])


class DisableFrameBarrier(unittest.TestCase):
    """Execute the real helper against controlled compositor snapshots.

    A neutral state is published before its framebuffer is submitted. Do not
    let a snapshot of that old frame admit the subsequent single-shot capture.
    """
    @staticmethod
    def state(frame=40, clock=3000, manual=True, brightness=1.0, animating=False):
        return {'rendered_frames': frame, 'animation_clock_ms': clock,
                'animation_clock_manual': manual,
                'wellbeing_effects': {'desaturation': 0.0,
                                     'brightness': brightness,
                                     'animating': animating}}

    def run_helper(self, applied, submitted):
        source = proof_text()
        match = re.search(r'^wb_await_off\(\) \{\n.*?^\}',
                          source, re.MULTILINE | re.DOTALL)
        self.assertIsNotNone(match)
        script = r'''set -eu
SAMPLES="$1"
CSTATE="$SAMPLES/current.json"
stage=0
cstate() {
    stage=$((stage + 1))
    for sample in "$SAMPLES/$stage-"*.json; do
        cp "$sample" "$CSTATE"
        if jq -e "$1" "$CSTATE" >/dev/null 2>&1; then
            printf 'observed:%s:%s\n' "$stage" "$(basename "$sample")"
            return 0
        fi
    done
    return 1
}
fail() { printf '%s\n' "$2" >&2; exit 7; }
''' + match.group(0) + '\nwb_await_off TEST\nprintf "capture-ready\\n"\n'
        with tempfile.TemporaryDirectory() as directory:
            for stage, samples in enumerate((applied, submitted), 1):
                for index, sample in enumerate(samples):
                    (Path(directory) / f'{stage}-{index}.json').write_text(json.dumps(sample))
            return subprocess.run(['bash', '-c', script, 'off-test', directory],
                                  capture_output=True, text=True, timeout=5)

    def test_neutral_state_waits_for_a_new_submitted_frame(self):
        result = self.run_helper([self.state(brightness=0.6), self.state()],
                                 [self.state(), self.state(frame=41)])
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.splitlines(),
                         ['observed:1:1-1.json', 'observed:2:2-1.json', 'capture-ready'])

    def test_stalled_counter_never_admits_capture(self):
        result = self.run_helper([self.state()], [self.state(), self.state()])
        self.assertEqual(result.returncode, 7)
        self.assertNotIn('capture-ready', result.stdout)

    def test_fade_out_cannot_settle_without_advancing_the_clock(self):
        result = self.run_helper([self.state(brightness=0.6, animating=True)],
                                 [self.state(frame=41)])
        self.assertEqual(result.returncode, 7)
        self.assertIn('fade-out found', result.stderr)

    def test_later_frame_must_remain_neutral_and_frozen(self):
        candidates = [self.state(frame=41, clock=3001),
                      self.state(frame=41, manual=False),
                      self.state(frame=41, brightness=0.8),
                      self.state(frame=41, animating=True),
                      self.state(frame='41'), self.state(frame=41.5)]
        for candidate in candidates:
            with self.subTest(candidate=candidate):
                result = self.run_helper([self.state()], [candidate])
                self.assertEqual(result.returncode, 7, result.stdout)
                self.assertNotIn('capture-ready', result.stdout)

    def test_applied_snapshot_requires_typed_clock_and_counter(self):
        for key in ('rendered_frames', 'animation_clock_ms'):
            for value in (None, True, '40', -1, 40.5):
                candidate = dict(self.state(), **{key: value})
                with self.subTest(key=key, value=value):
                    result = self.run_helper([candidate], [self.state(frame=41)])
                    self.assertEqual(result.returncode, 7, result.stdout)
                    self.assertIn('typed frozen clock', result.stderr)
        result = self.run_helper([self.state(manual=False)], [self.state(frame=41)])
        self.assertEqual(result.returncode, 7)

    def test_every_immediate_off_capture_uses_the_barrier(self):
        source = proof_text()
        for label in ('gray', 'fade', 'both'):
            self.assertRegex(source, 'wb_await_off G-WELLBEING-PIXEL-' + label.upper()
                             + r'\nwb_capture ' + label + '-off\n')


class AnimClockSync(unittest.TestCase):
    """Execute the real anim_clock against controlled compositor snapshots.

    The compositor polls the clock file once per loop pass, after input
    dispatch, so an Escape or click sent right after anim_clock writes
    is processed on the old clock and a reopened menu never leaves t=0
    (G-TRANSIENT-CLOSE-CLOCK). anim_clock must therefore wait for the
    published state to show the new clock value before returning, and
    must still return promptly when the clock never lands.
    """

    def extract(self, name):
        match = re.search(r'^%s\(\) \{\n.*?^\}' % re.escape(name),
                          proof_text(), re.MULTILINE | re.DOTALL)
        self.assertIsNotNone(match, f'{name}() went missing from the proof')
        return match.group(0)

    def run_calls(self, initial, updates, calls, sync_s='2'):
        """Run anim_clock calls while a driver thread publishes states.

        initial: state dict written before launch (or None for no file).
        updates: [(delay_seconds, state_dict)] applied in order.
        calls: shell lines run sequentially after the helpers load.
        Returns (returncode, elapsed_seconds, clock_file_body, stdout).
        """
        script = r'''set -eu
CSTATE="$1"
TUNA_ANIMATION_CLOCK="$2"
TUNA_ANIM_CLOCK_SYNC_S="$3"
_anim_clock_base=
cstate() {
    end=$(( $(date +%s) + ${3:-5} ))
    while [ "$(date +%s)" -le "$end" ]; do
        [ -s "$CSTATE" ] && jq -e "$1" "$CSTATE" >/dev/null 2>&1 && return 0
        sleep 0.2
    done
    return 1
}
''' + '\n'.join((self.extract('anim_clock'),
                 self.extract('_anim_clock_sync'),
                 self.extract('real_clock'))) + '\n' + '\n'.join(calls) + '\n'
        with tempfile.TemporaryDirectory() as directory:
            cstate = Path(directory) / 'state.json'
            clock = Path(directory) / 'clock'
            if initial is not None:
                cstate.write_text(json.dumps(initial))
            stop = threading.Event()

            def drive():
                for delay, state in updates:
                    if stop.wait(delay):
                        return
                    cstate.write_text(json.dumps(state))

            thread = threading.Thread(target=drive, daemon=True)
            start = time.monotonic()
            proc = subprocess.Popen(['bash', '-c', script, 'animclock-test',
                                     str(cstate), str(clock), sync_s],
                                    stdout=subprocess.PIPE,
                                    stderr=subprocess.PIPE, text=True)
            thread.start()
            try:
                stdout, _ = proc.communicate(timeout=30)
            finally:
                stop.set()
                thread.join(timeout=5)
            elapsed = time.monotonic() - start
            body = clock.read_text().strip() if clock.exists() else None
            return proc.returncode, elapsed, body, stdout

    @staticmethod
    def state(ms, manual=True):
        return {'animation_clock_ms': ms, 'animation_clock_manual': manual}

    def test_step_waits_for_the_published_clock(self):
        # Freeze at 910824, then step to 911124: anim_clock must not
        # return from the step until the published clock shows it.
        rc, elapsed, body, _ = self.run_calls(
            self.state(0, manual=False),
            [(0.7, self.state(910824)), (1.4, self.state(911124))],
            ['anim_clock 0', 'anim_clock 300'])
        self.assertEqual(rc, 0)
        self.assertEqual(body, '300')
        self.assertGreaterEqual(elapsed, 1.2, 'returned before the clock landed')

    def test_stuck_clock_is_bounded(self):
        # The clock never reaches base+300: anim_clock still returns
        # (bounded wait), having written the value.
        rc, elapsed, body, _ = self.run_calls(
            self.state(910974), [],
            ['anim_clock 0', 'anim_clock 300'], sync_s='2')
        self.assertEqual(rc, 0)
        self.assertEqual(body, '300')
        self.assertGreaterEqual(elapsed, 1.5, 'did not wait for the clock')
        self.assertLess(elapsed, 8, 'wait was not bounded')

    def test_no_state_file_returns_at_once(self):
        rc, elapsed, body, _ = self.run_calls(
            None, [], ['anim_clock 300'])
        self.assertEqual(rc, 0)
        self.assertEqual(body, '300')
        self.assertLess(elapsed, 2, 'waited without a published state')

    def test_real_clock_rebases(self):
        # Freeze at 5000, resume real time, freeze again at 8000: the
        # second freeze must learn the new base, not reuse 5000.
        rc, elapsed, body, _ = self.run_calls(
            self.state(5000),
            [(0.5, self.state(0, manual=False)),
             (1.0, self.state(8000)),
             (1.5, self.state(8150))],
            ['anim_clock 0',
             'real_clock || { echo REALCLOCK-FAILED; exit 7; }',
             'anim_clock 0', 'anim_clock 150'])
        self.assertEqual(rc, 0)
        self.assertEqual(body, '150')
        self.assertGreaterEqual(elapsed, 1.3, 'returned before the rebase landed')


class RampBreakDuration(unittest.TestCase):
    # The fade and combined ramps sample seven clock steps, and each
    # capture costs seconds of wall time in the journey lane, so the ramp
    # runs ~90s from the break firing to the last capture. A 60s break
    # ends mid-ramp: the fade switches off and the 2000ms sample reads
    # brightness 1.0 instead of 0.6444 (run 49728461556, main fb594e66).
    # The ramp gates must configure a break that outlives the ramp.
    RAMP_GATES = ('G-WELLBEING-PIXEL-FADE', 'G-WELLBEING-PIXEL-BOTH')
    # Twice the observed ~90s fire-to-finish, rounded; the gates set 300.
    MIN_DURATION_SECONDS = 180

    @classmethod
    def setUpClass(cls):
        cls.lines = proof_text().splitlines()

    def gate_duration(self, gate):
        start = next(i for i, line in enumerate(self.lines)
                     if re.match(r'\s*wb_gate_begin\s+%s\s*$' % gate, line))
        end = next((i for i in range(start + 1, len(self.lines))
                    if re.match(r'\s*wb_gate_begin\s+', self.lines[i])),
                   len(self.lines))
        found = [int(m.group(1)) for line in self.lines[start:end]
                 for m in [re.search(r'duration-seconds\s+(\d+)', line)] if m]
        self.assertEqual(len(found), 1,
                         f'{gate}: expected one break duration, got {found}')
        return found[0]

    def test_ramp_gate_break_outlives_ramp(self):
        for gate in self.RAMP_GATES:
            duration = self.gate_duration(gate)
            self.assertGreaterEqual(
                duration, self.MIN_DURATION_SECONDS,
                f'{gate}: break lasts {duration}s, below the ~90s a slow-lane '
                f'ramp needs; the break ends mid-ramp and the fade reads 1.0')




class TransientCloseWaitsForDrawnMenu(unittest.TestCase):
    """G-TRANSIENT-CLOSE-CLOCK closes only a menu the compositor holds.

    The shell plays BoxPointer.open on its own read of the proof clock,
    and at opacity 0 GTK draws no buffer at all, so a menu (re)opened on
    the frozen clock has no frame until the shell ticks after anim_clock
    (which waits only for the compositor's clock). An Escape or outside
    click sent before then closes a menu the compositor never retained,
    with nothing to draw the close from: merge-group runs 49795657623
    (second Escape) and 49762500139 (outside click). Every close input
    in the gate must follow a menu_drawn wait made since the menu last
    opened and the clock last moved.
    """

    def gate(self):
        text = proof_text()
        start = text.index('# BoxPointer.close (#501)')
        end = text.index('pass G-TRANSIENT-CLOSE-CLOCK', start)
        return text[start:end].splitlines()

    def test_the_pixel_checks_run_over_a_plain_backdrop(self):
        # The predicted frame holds only over a flat background (#3112), and
        # earlier gates leave windows with text behind the date menu.
        text = proof_text()
        up = text.index('menu_backdrop_up\n', text.index('# BoxPointer.close (#501)'))
        self.assertLess(up, text.index('menu_close_grab before'))
        self.assertGreater(text.index('menu_backdrop_down\n', up),
                           text.index('tuna-menu-close-pixels.py" check-open'))

    def test_menu_drawn_waits_for_a_retained_menu(self):
        body = '\n'.join(self.gate())
        match = re.search(r'^menu_drawn\(\) \{\n(.*?)^\}', body,
                          re.MULTILINE | re.DOTALL)
        self.assertIsNotNone(match, 'menu_drawn() went missing from the gate')
        self.assertIn('.menu_close.retained == 1', match.group(1))

    def test_every_close_input_follows_menu_drawn(self):
        inputs = 0
        drawn = False
        for line in self.gate():
            stripped = line.strip()
            if stripped.startswith(('open_calendar', 'anim_clock ')):
                drawn = False
            elif stripped.startswith('menu_drawn ||'):
                drawn = True
            elif stripped == 'xdotool key Escape' or (
                    stripped.startswith('xdotool mousemove') and 'click 1' in stripped
                    and '$a11y_button' not in stripped):
                inputs += 1
                self.assertTrue(drawn, f'close input sent before menu_drawn: {stripped}')
                drawn = False
        self.assertEqual(inputs, 3, 'first Escape, second Escape, outside click')


class PosixShellParts(unittest.TestCase):
    """The proof is #!/bin/sh (dash in CI) and sources its parts."""

    def test_no_part_slices_the_positional_parameters(self):
        # dash exits 2 on "${@:2}" (Bad substitution); bash -n accepts it.
        parts = sorted((ROOT / 'scripts/lib').glob('tuna-gtk-shell-proof-part-*.sh'))
        self.assertTrue(parts, 'no proof parts found')
        found = [f'{part.name}:{number}' for part in parts
                 for number, line in enumerate(part.read_text().splitlines(), 1)
                 if '${@:' in line]
        self.assertEqual(found, [], 'bash-only ${@:n} in a POSIX sh proof part')

    def test_no_part_uses_process_substitution(self):
        # dash stops the whole part at `< <(...)`; bash -n accepts it.
        parts = sorted((ROOT / 'scripts/lib').glob('tuna-gtk-shell-proof-part-*.sh'))
        self.assertTrue(parts, 'no proof parts found')
        found = [f'{part.name}:{number}' for part in parts
                 for number, line in enumerate(part.read_text().splitlines(), 1)
                 if '< <(' in line and not line.lstrip().startswith('#')]
        self.assertEqual(found, [], 'bash-only < <(...) in a POSIX sh proof part')


if __name__ == '__main__':
    unittest.main()
