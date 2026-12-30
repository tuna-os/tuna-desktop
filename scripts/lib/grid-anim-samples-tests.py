#!/usr/bin/env python3
"""No GUI: the app grid's trace samples checked against GNOME 51's curves."""
import importlib.util
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

import yaml

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location(
    'samples', Path(__file__).with_name('grid-anim-samples.py'))
samples = importlib.util.module_from_spec(spec)
spec.loader.exec_module(samples)

PREFIX = 'tuna-shell-gtk: grid-anim '
ROOT = Path(__file__).resolve().parents[2]
def proof_text():
    # tuna-gtk-shell-proof is split into parts it sources in place; read
    # the whole logical script.
    return ''.join((ROOT / p).read_text() for p in (
        'scripts/tuna-gtk-shell-proof',
        'scripts/lib/tuna-gtk-shell-proof-part-1.sh',
        'scripts/lib/tuna-gtk-shell-proof-part-2.sh',
        'scripts/lib/tuna-gtk-shell-proof-part-3.sh',
        'scripts/lib/tuna-gtk-shell-proof-part-4.sh'))

PROOF = proof_text()
GRID_SAMPLES = 'grid_samples() {' + PROOF.split('grid_samples() {', 1)[1].split('\n}', 1)[0] + '\n}'


def dots_line(position, n=2, hover=(), pressed=(), skew=0.0):
    items = []
    for i in range(n):
        scale, opacity = samples.dot_look(position, i, i in hover, i in pressed)
        items.append(f'{i}:{scale + skew:.6f}:{opacity:.6f}:{int(i in hover)}:{int(i in pressed)}')
    return f'{PREFIX}page-dots position={position:.6f} dots={",".join(items)}'


def switch_log(start=0.0, end=1.0, times=(0.0, 0.0, 16.7, 33.4, 150.0, 283.5, 300.2),
               curve=None, ms=300.0, dots=True):
    curve = curve or (lambda e: samples.expected_position(start, end, e))
    lines = []
    for elapsed in times:
        position = curve(elapsed)
        lines.append(f'{PREFIX}page-switch frame elapsed={elapsed:.3f} position={position:.6f} '
                     f'from={start:.6f} to={end:.6f} ms={ms:.3f}')
        if dots:
            lines.append(dots_line(position))
    return '\n'.join(lines) + '\n'


def check(text, start=0.0, end=1.0):
    frames, dots = samples.parse(text)
    return samples.check_switch(frames, dots, start, end)


class CurveTests(unittest.TestCase):
    def test_gnome_constants(self):
        self.assertEqual(samples.PAGE_SWITCH_MS, 300.0)
        self.assertAlmostEqual(samples.expected_position(0.0, 1.0, 150.0), 0.875)
        self.assertAlmostEqual(samples.expected_position(2.0, 1.0, 150.0), 1.125)
        self.assertEqual(samples.expected_position(0.0, 1.0, 400.0), 1.0)
        self.assertEqual(samples.dot_look(0.0, 0, False, False), (1.0, 1.0))
        self.assertEqual(samples.dot_look(0.0, 1, False, False), (2.0 / 3.0, 128.0 / 255.0))
        self.assertEqual(samples.dot_look(0.0, 1, True, True), (0.5, 1.0))


class SwitchTests(unittest.TestCase):
    def test_gnome_switch_passes(self):
        self.assertEqual(check(switch_log()), [])
        self.assertEqual(check(switch_log(start=1.0, end=0.0), start=1.0, end=0.0), [])

    def test_a_linear_slide_fails(self):
        errors = check(switch_log(curve=lambda e: min(e / 300.0, 1.0)))
        self.assertTrue(any('ease-out-cubic' in e for e in errors), errors)

    def test_another_duration_fails(self):
        times = (0.0, 50.0, 100.0, 200.2)
        log = switch_log(times=times, ms=200.0,
                         curve=lambda e: samples.out_cubic(e / 200.0))
        errors = check(log)
        self.assertTrue(any("not GNOME's 300 ms" in e for e in errors), errors)

    def test_a_jump_fails(self):
        errors = check(switch_log(times=(0.0, 300.0)))
        self.assertTrue(any('frames between the pages' in e for e in errors), errors)

    def test_an_unfinished_switch_fails(self):
        errors = check(switch_log(times=(0.0, 16.7, 33.4, 150.0)))
        self.assertTrue(any('last frame' in e for e in errors), errors)

    def test_dots_must_follow_the_pages(self):
        errors = check(switch_log(dots=False))
        self.assertIn('no page-dots samples', errors)
        log = switch_log(dots=False) + dots_line(0.0) + '\n' + dots_line(1.0) + '\n'
        errors = check(log)
        self.assertTrue(any('page-dots samples between' in e for e in errors), errors)
        skewed = switch_log() + dots_line(1.0, skew=0.01) + '\n'
        errors = check(skewed)
        self.assertTrue(any('dot 0 at position 1.0' in e for e in errors), errors)

    def test_hover_and_pressed_dots_are_gnome_looks(self):
        log = switch_log() + dots_line(1.0, hover=(0,), pressed=(0,)) + '\n'
        self.assertEqual(check(log), [])


class DiagnosticTests(unittest.TestCase):
    def test_sparse_correct_samples_still_fail_coverage_not_the_curve(self):
        # Installed journey 41181908245 / aee02d6, second page switch.
        text = switch_log(times=(0.0, 0.0, 100.002, 319.017))
        frames, dots = samples.parse(text)
        self.assertEqual(samples.check_switch(frames, dots, 0.0, 1.0), [
            '1 frames between the pages, fewer than 2',
            '1 page-dots samples between the pages, fewer than 2',
        ])
        report = '\n'.join(samples.switch_diagnostics(frames, dots, 0.0, 1.0))
        self.assertIn('1/2 required intermediate page frames', report)
        self.assertIn('1/2 required intermediate page-dot updates', report)
        self.assertIn('219.015 ms (100.002 -> 319.017 ms)', report)
        self.assertIn('repeated frame times: 1', report)
        self.assertIn('callback samples, not presentation', report)

    def test_a_jump_remains_a_failure_even_with_correct_endpoints(self):
        frames, dots = samples.parse(switch_log(times=(0.0, 0.0, 333.340)))
        self.assertEqual(samples.check_switch(frames, dots, 0.0, 1.0), [
            '0 frames between the pages, fewer than 2',
            '0 page-dots samples between the pages, fewer than 2',
        ])
        report = '\n'.join(samples.switch_diagnostics(frames, dots, 0.0, 1.0))
        self.assertIn('0/2 required intermediate page frames', report)
        self.assertIn('333.340 ms (0.000 -> 333.340 ms)', report)
        self.assertIn('maximum GNOME position error: 0.000000000 page', report)

    def test_wrong_curve_is_reported_independently_of_ample_coverage(self):
        frames, dots = samples.parse(switch_log(curve=lambda e: min(e / 300.0, 1.0)))
        self.assertTrue(any('ease-out-cubic' in error
                            for error in samples.check_switch(frames, dots, 0.0, 1.0)))
        report = '\n'.join(samples.switch_diagnostics(frames, dots, 0.0, 1.0))
        self.assertIn('4/2 required intermediate page frames', report)
        self.assertIn('maximum GNOME position error: 0.375000000 page', report)

    def test_empty_or_stalled_clock_does_not_invent_a_gap(self):
        for times in ((), (0.0, 0.0)):
            frames, dots = samples.parse(switch_log(times=times))
            self.assertTrue(samples.check_switch(frames, dots, 0.0, 1.0))
            report = '\n'.join(samples.switch_diagnostics(frames, dots, 0.0, 1.0))
            self.assertIn('no advancing frame-time samples', report)
            self.assertNotIn('largest logged frame-time gap', report)


    def test_tick_observations_preserve_counters_and_explicit_unavailability(self):
        observed = (
            'clock_us=1000 monotonic_us=1010 run_ns=2000 wait_ns=3000 '
            'timeslices=2 schedstat=available delta=baseline-or-reset observation_us=4',
            'clock_us=18000 monotonic_us=18012 run_ns=5000 wait_ns=9000 '
            'timeslices=3 schedstat=available wall_delta_us=17002 run_delta_ns=3000 '
            'wait_delta_ns=6000 observation_us=3',
            'clock_us=35000 monotonic_us=35010 schedstat=unavailable reason=read observation_us=5',
        )
        text = switch_log() + '\n'.join(PREFIX + 'page-switch tick ' + line for line in observed)
        self.assertEqual(samples.tick_diagnostics(text), list(observed))
        self.assertEqual(check(text), [])
        self.assertEqual(samples.tick_diagnostics(switch_log()), [])


class SnapTests(unittest.TestCase):
    def test_page_and_dots_jump_with_spatial_motion_suppressed(self):
        for motion in ('off', 'fade-only'):
            with self.subTest(motion=motion):
                frames, dots = samples.parse(dots_line(0.0) + '\n')
                self.assertEqual(samples.check_snap(frames, dots, 0.0, motion), [])
                frames, dots = samples.parse(switch_log(start=1.0, end=0.0))
                errors = samples.check_snap(frames, dots, 0.0, motion)
                self.assertTrue(any('animated frame' in error for error in errors), errors)
                self.assertTrue(any('the dots passed through' in error for error in errors), errors)
                self.assertIn('no page-dots samples', samples.check_snap([], [], 0.0, motion))

    def test_reduced_motion_needs_a_completed_arrow_fade(self):
        start = ('start', '200', 'fade-only')
        settle = ('settle', '217', '')
        self.assertEqual(samples.check_arrow_policy([start, settle], 'fade-only'), [])
        for trace in ([], [start], [settle, start], [start, ('settle', '199', '')],
                      [('start', '199', 'fade-only'), settle], [('start', '200', 'full'), settle],
                      [('instant', '', 'fade-only')]):
            with self.subTest(trace=trace):
                self.assertTrue(samples.check_arrow_policy(trace, 'fade-only'))

    def test_off_requires_arrow_updates_without_a_fade(self):
        instant = ('instant', '', 'off')
        self.assertEqual(samples.check_arrow_policy([instant], 'off'), [])
        self.assertTrue(samples.check_arrow_policy([], 'off'))
        self.assertTrue(samples.check_arrow_policy([instant, ('start', '200', 'off')], 'off'))
        self.assertTrue(samples.check_arrow_policy([('instant', '', 'fade-only')], 'off'))


class CommandTests(unittest.TestCase):
    def test_reads_from_the_offset(self):
        with tempfile.NamedTemporaryFile('w', suffix='.log', delete=False) as log:
            log.write(switch_log(times=(0.0, 300.0)))
            offset = log.tell()
            log.write(switch_log())
        self.assertEqual(samples.main(['--log', log.name, '--from', '0', '--to', '1']), 1)
        self.assertEqual(samples.main(['--log', log.name, '--offset', str(offset),
                                       '--from', '0', '--to', '1']), 0)
        Path(log.name).unlink()

    def test_reduced_motion_cli_requires_both_snap_and_fade(self):
        arrow_fade = (PREFIX + 'page-arrow start ms=200 motion=fade-only\n'
                      + PREFIX + 'page-arrow settle ms=200\n')
        arrow_snap = PREFIX + 'page-arrow instant motion=fade-only\n'
        with tempfile.TemporaryDirectory() as directory:
            log = Path(directory) / 'nested.log'
            for text, status in ((dots_line(1.0) + '\n' + arrow_fade, 0),
                                 (dots_line(1.0) + '\n' + arrow_snap, 1),
                                 (switch_log() + arrow_fade, 1)):
                log.write_text(text)
                result = subprocess.run(
                    [sys.executable, str(Path(samples.__file__)), '--log', str(log),
                     '--to', '1', '--motion', 'fade-only'], capture_output=True, timeout=10)
                self.assertEqual(result.returncode, status, result.stderr)


class RetentionTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        (self.root / 'scripts').symlink_to(ROOT / 'scripts', target_is_directory=True)
        self.jobs = yaml.safe_load((ROOT / '.github/workflows/ci.yml').read_text())['jobs']

    def run_samples(self, artifacts, text):
        artifacts.mkdir(parents=True, exist_ok=True)
        log = artifacts / 'nested.log'
        log.write_text(text)
        result = subprocess.run(
            ['sh', '-ec', GRID_SAMPLES + '\ngrid_samples 0 next-again --from 0 --to 1\n'
             'echo proof-continued'],
            env={**os.environ, 'ROOT': str(ROOT), 'PY': sys.executable,
                 'ARTIFACTS': str(artifacts), 'LOG': str(log)},
            capture_output=True, text=True, timeout=10)
        self.assertEqual(log.read_text(), text)
        return result

    def prepare_journey(self):
        step = next(step for step in self.jobs['journey-shard']['steps']
                    if step.get('run', '').startswith('scripts/ci-prepare-artifacts '))
        self.assertEqual(step['if'], 'always()')
        result = subprocess.run(['sh', '-ec', step['run']], cwd=self.root,
                                capture_output=True, text=True, timeout=10)
        self.assertEqual(result.returncode, 0, result.stderr)

    def upload_root(self, job, name, path=None):
        # A shard's upload may hold several roots (journey-shard uploads
        # journey-artifacts/ and package-artifacts/installed/); the
        # aggregator merges them into the journey-shots and gtk-shell
        # artifacts at the same relative paths.
        step = next(step for step in self.jobs[job]['steps']
                    if step.get('with', {}).get('name') == name)
        self.assertEqual(step['if'], 'always()')
        paths = step['with']['path'].split()
        self.assertIn(path or paths[0], paths)
        return self.root / (path or paths[0])

    def test_failed_matcher_preserves_output_trace_and_status_in_both_uploads(self):
        text = switch_log(times=(0.0, 300.0))
        for directory in ('package-artifacts/installed/controls', 'gtk-shell-artifacts'):
            artifacts = self.root / directory
            result = self.run_samples(artifacts, text)
            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertNotIn('proof-continued', result.stdout)
            output = artifacts / 'grid-anim-samples-next-again.txt'
            self.assertIn(str(output), result.stderr)
            self.assertIn(str(artifacts / 'nested.log'), result.stderr)
            self.assertIn('fewer than 2', output.read_text())
            self.assertIn('source ' + str(artifacts / 'nested.log'), output.read_text())
            self.assertIn('byte offset 0', output.read_text())
            self.assertIn('0/2 required intermediate page frames', output.read_text())
            self.assertIn('largest logged frame-time gap: 300.000 ms', output.read_text())
            self.assertIn('frame 300.000 ms', output.read_text())
            self.assertIn(output.read_text(), result.stderr)

        # An early failure has no assertions.txt, final screenshot or other
        # sample outputs. Only existing animation diagnostics are duplicated.
        controls = self.root / 'package-artifacts/installed/controls'
        (controls / 'private-state.txt').write_text('unrelated fixture state')
        os.mkfifo(controls / 'audio-events')
        self.prepare_journey()
        journey = self.upload_root('journey-shard', 'journey-shard-${{ matrix.shard }}',
                                   'journey-artifacts/') / 'installed-controls'
        self.assertEqual({p.name for p in journey.iterdir()},
                         {'nested.log', 'grid-anim-samples-next-again.txt'})
        for name in ('nested.log', 'grid-anim-samples-next-again.txt'):
            self.assertEqual((journey / name).read_bytes(), (controls / name).read_bytes())
            gtk = self.upload_root('gtk-shell-shard', 'gtk-shell-shard-${{ matrix.shard }}')
            self.assertTrue((gtk / name).is_file())
        self.assertFalse((controls / 'audio-events').exists())

    def test_successful_matcher_remains_successful_and_quiet(self):
        result = self.run_samples(self.root / 'gtk-shell-artifacts', switch_log())
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stderr, '')
        self.assertEqual(result.stdout, 'proof-continued\n')

    def test_failure_before_installed_proof_creates_no_diagnostics(self):
        self.prepare_journey()
        self.assertFalse((self.root / 'journey-artifacts/installed-controls').exists())


if __name__ == '__main__':
    unittest.main()
