"""scripts/tuna-overview-motion-reference on a synthetic capture (not GNOME output)."""
import copy
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / 'tuna-overview-motion-reference'
SAMPLER = Path(__file__).resolve().parents[2] / 'tests' / 'gnome-reference' / 'overview-motion.js'
FIXTURE = Path(__file__).resolve().parent / 'fixtures' / 'overview-motion'


class OverviewMotionReference(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.tmp)
        self.capture = self.tmp / 'capture'
        shutil.copytree(FIXTURE, self.capture)
        self.raw = json.loads((self.capture / 'overview-motion.json').read_text())

    def run_script(self, raw=None):
        if raw is not None:
            (self.capture / 'overview-motion.json').write_text(json.dumps(raw))
        out = self.tmp / 'reference.json'
        done = subprocess.run(['python3', '-I', str(SCRIPT), '--capture', str(self.capture), '--out', str(out)],
                              capture_output=True, text=True)
        return done, out

    def test_distils_a_complete_capture(self):
        done, out = self.run_script()
        self.assertEqual(done.returncode, 0, done.stderr)
        ref = json.loads(out.read_text())
        self.assertEqual(ref['gnome']['gnome_shell'], '51.0')
        self.assertEqual(ref['gnome']['image'][0], 'image')
        for name in ('open', 'close'):
            d = ref['directions'][name]
            self.assertEqual([s['t_ms'] for s in d['samples']], [0, 25, 50, 100, 150, 200, 250])
            self.assertEqual(d['transitions'][0]['mode'], 'EASE_OUT_QUAD')
            self.assertEqual(d['samples'][0]['box_shadow']['blur'], 8)
            self.assertEqual(d['settled']['clip_radius'], 12)

    def rejects(self, mutate, text):
        raw = copy.deepcopy(self.raw)
        mutate(raw)
        done, out = self.run_script(raw)
        self.assertNotEqual(done.returncode, 0)
        self.assertIn(text, done.stderr)
        self.assertFalse(out.exists())

    def test_rejects_a_missing_sample(self):
        self.rejects(lambda r: r['samples']['open'].pop(3), 'open: samples at')

    def test_rejects_a_missing_direction(self):
        self.rejects(lambda r: r['samples'].pop('close'), 'close: samples at')

    def test_rejects_a_missing_card_field(self):
        self.rejects(lambda r: r['samples']['close'][2]['card'].pop('box_shadow'), 'close 50 ms: card is missing box_shadow')

    def test_rejects_an_incomplete_shadow(self):
        self.rejects(lambda r: r['settled']['open']['card']['box_shadow'].pop('spread'), 'box-shadow is missing spread')

    def test_rejects_a_null_clip_radius(self):
        self.rejects(lambda r: r['samples']['open'][1]['card'].update(clip_radius=None), 'no clip radius')

    def test_rejects_no_card(self):
        self.rejects(lambda r: r['samples']['open'][1].update(card=None), 'no workspace card')

    def test_accepts_close_settled_without_card_when_overview_hidden(self):
        raw = copy.deepcopy(self.raw)
        raw['settled']['close'].update(card=None, overview={'visible': False})
        done, out = self.run_script(raw)
        self.assertEqual(done.returncode, 0, done.stderr)
        settled = json.loads(out.read_text())['directions']['close']['settled']
        self.assertEqual(settled, {'card': None, 'overview_visible': False})

    def test_sampler_record_without_card_carries_the_overview_block(self):
        """Run the sampler's own record() with stubbed Main/stage/St; its
        card-less result must feed the validator's close-settled check."""
        js = SAMPLER.read_text()
        self.assertIn('return {card: null, overview}', js)
        start = js.index('function find(')
        end = js.index('async function screenshot(')
        harness = (
            "class Widget {}\n"
            "const St = {Widget};\n"
            "const Main = {overview: {visible: false, _overview: {controls: {_stateAdjustment: {value: 0}}}}};\n"
            "const global = {stage: {get_children: () => []}};\n"
            + js[start:end] +
            "\nprocess.stdout.write(JSON.stringify(record()));\n")
        rec = {'card': None, 'overview': {'visible': False}}
        if shutil.which('node'):
            done = subprocess.run(['node', '--input-type=module', '-e', harness],
                                  capture_output=True, text=True)
            self.assertEqual(done.returncode, 0, done.stderr)
            rec = json.loads(done.stdout)
            self.assertIsNone(rec['card'])
            self.assertEqual(rec['overview'], {'visible': False, 'animation_progress': 0})
        raw = copy.deepcopy(self.raw)
        raw['settled']['close'].update(rec)
        done, _ = self.run_script(raw)
        self.assertEqual(done.returncode, 0, done.stderr)

    def test_rejects_close_settled_without_card_when_overview_visible(self):
        def mutate(r):
            r['settled']['close'].update(card=None, overview={'visible': True})
        self.rejects(mutate, 'close settled: no workspace card')

    def test_rejects_open_settled_without_card(self):
        def mutate(r):
            r['settled']['open'].update(card=None, overview={'visible': False})
        self.rejects(mutate, 'open settled: no workspace card')

    def test_rejects_missing_transitions(self):
        self.rejects(lambda r: r['transitions'].pop('open'), 'open: no transitions')

    def test_rejects_a_missing_frame(self):
        (self.capture / 'overview-open-0025.png').unlink()
        done, _ = self.run_script()
        self.assertNotEqual(done.returncode, 0)
        self.assertIn('frame overview-open-0025.png is missing', done.stderr)


if __name__ == '__main__':
    unittest.main()
