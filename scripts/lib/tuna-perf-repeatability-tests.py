#!/usr/bin/env python3
"""Execute the actual workflow shell with controlled command receipts.

No images, guest disks or VMs are created. These tests qualify workflow control
flow only; twelve real acquisitions and measurement qualification remain CI work.
"""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


def measurement_script(profile):
    if profile not in ("diagnostic", "stock"):
        raise ValueError("fixed profile required")
    source = (ROOT / '.github/workflows/performance-baseline.yml').read_text()
    expected = "        run: scripts/tuna-perf-profile-pairs " + profile
    if source.count(expected) != 1:
        raise ValueError("actual fixed-profile measurement step missing or duplicated")
    return "set -euo pipefail\n" + expected.strip()[5:] + "\n"


SHELL_COMMAND = r'''#!/bin/sh
set -eu
name=${0##*/}
printf '%s\000' "$(($# + 1))" "$name" "$@" >> "$RECEIPTS"
if [ "$name" = sudo ] && [ -n "${FAIL_IMAGE_BUILD:-}" ] && [ "${1:-}" = podman ] && [ "${2:-}" = build ]; then
    exit 17
fi
'''


COMMAND = r'''#!/usr/bin/env python3
import json,os,sys
from pathlib import Path
name=Path(sys.argv[0]).name
args=sys.argv[1:]
row={'command':name,'args':args}
if name=='tuna-vm-perf':
    row['desktop']=args[args.index('--desktop')+1]
    row['out']=args[args.index('--out')+1]
    row['meta']=[args[i+1] for i,v in enumerate(args) if v=='--meta']
    repeat=next(v.split('=',1)[1] for v in row['meta'] if v.startswith('acquisition_repeat='))
    row['profile']=args[args.index('--gnome-profile')+1]
    row['case']=row['profile']+':'+repeat+':'+row['desktop']
with open(os.environ['RECEIPTS'],'ab') as stream:
    stream.write(b'\0'.join([str(len(args)+1).encode(),os.fsencode(name),*(os.fsencode(arg) for arg in args)])+b'\0')
if name=='tuna-vm-perf':
    target=Path(row['out']);target.mkdir(parents=True,exist_ok=True)
    sys.path.insert(0, str(Path.cwd()/'scripts/lib'))
    from perf_vm_lifetime import Handoff, cleanup_owned_vm
    import subprocess
    handoff=Handoff(target,row['profile'],row['desktop'],int(row['case'].split(':')[1]))
    child=subprocess.Popen(['/usr/bin/python3','-c','import time; time.sleep(30)'])
    try:
        handoff.attach(child)
        cleanup_owned_vm(child,handoff=handoff)
    finally:
        handoff.close()
    row['controlled_host_child_only_not_qemu']=True
    (target/'controlled-command-receipt.json').write_text(json.dumps(row))
    if row['case']==os.environ.get('FAIL_CASE'):
        sys.exit(9)
'''


def _read_receipts(path):
    fields = path.read_bytes().split(b'\0') if path.exists() else [b'']
    if fields.pop() != b'':
        raise ValueError("unterminated command receipt")
    rows = []
    position = 0
    while position < len(fields):
        count = int(fields[position])
        if count < 1 or position + count >= len(fields):
            raise ValueError("invalid command receipt field count")
        name, *args = [os.fsdecode(field) for field in fields[position+1:position+count+1]]
        position += count + 1
        row = {'command': name, 'args': args}
        if name == 'tuna-vm-perf':
            row['desktop'] = args[args.index('--desktop')+1]
            row['out'] = args[args.index('--out')+1]
            row['meta'] = [args[i+1] for i, v in enumerate(args) if v == '--meta']
            repeat = next(v.split('=', 1)[1] for v in row['meta'] if v.startswith('acquisition_repeat='))
            row['profile'] = args[args.index('--gnome-profile')+1]
            row['case'] = row['profile']+':'+repeat+':'+row['desktop']
        rows.append(row)
    return rows


class Repeatability(unittest.TestCase):
    def execute(self, failure=None, image_failure=False, receipt_failure=False, thread_diagnostics=None, hw_cursor=None, runa=None):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            commands = root / 'commands'
            commands.mkdir()
            (root / 'scripts').mkdir()
            for name in ('sudo', 'truncate', 'rm'):
                path = commands / name
                path.write_text(SHELL_COMMAND)
                path.chmod(0o755)
            path = root / 'scripts/tuna-vm-perf'
            path.write_text(COMMAND)
            path.chmod(0o755)
            for name in ('base-digest', 'shared-image-id-diagnostic', 'shared-image-id-stock', 'gnome-version', 'baseline-packages.txt'):
                (root / name).write_text('controlled-original-' + name + '\n')
            helper = root / 'scripts/tuna-perf-profile-pairs'
            helper.write_bytes((ROOT / 'scripts/tuna-perf-profile-pairs').read_bytes())
            helper.chmod(0o755)
            library=root/'scripts/lib/perf_vm_lifetime.py'
            library.parent.mkdir(parents=True,exist_ok=True)
            library.write_bytes((ROOT/'scripts/lib/perf_vm_lifetime.py').read_bytes())
            if receipt_failure:
                python = commands / 'python3'
                python.write_text('#!/bin/sh\nif [ "$1" = - ]; then exit 23; fi\nexec /usr/bin/python3 "$@"\n')
                python.chmod(0o755)
            receipts = root / 'receipts.argv'
            env = dict(os.environ, PATH=str(commands) + os.pathsep + os.environ['PATH'],
                       RECEIPTS=str(receipts), GITHUB_SHA='controlled-source', FAIL_CASE=failure or '', FAIL_IMAGE_BUILD='1' if image_failure else '')
            env.pop('PERF_THREAD_DIAGNOSTICS', None)
            if thread_diagnostics is not None:
                env['PERF_THREAD_DIAGNOSTICS'] = thread_diagnostics
            env.pop('PERF_HW_CURSOR', None)
            if hw_cursor is not None:
                env['PERF_HW_CURSOR'] = hw_cursor
            env.pop('PERF_RUNA', None)
            if runa is not None:
                env['PERF_RUNA'] = runa
            results = [subprocess.run(['bash', '-c', measurement_script(profile)], cwd=root, env=env,
                                      capture_output=True, text=True, timeout=30) for profile in ('diagnostic', 'stock')]
            result = next((r for r in results if r.returncode), results[-1])
            statuses = [json.loads((root / path / 'acquisition-status.json').read_text()) if (root / path / 'acquisition-status.json').exists() else None for path in ('perf-artifacts', 'perf-artifacts/stock')]
            rows = _read_receipts(receipts)
            artifacts = sorted(str(path.relative_to(root)) for path in (root / 'perf-artifacts').rglob('controlled-command-receipt.json'))
            return result, rows, artifacts, statuses

    def test_actual_shell_retains_twelve_distinct_fresh_guest_measurements_and_order_metadata(self):
        result, rows, artifacts, statuses = self.execute()
        self.assertEqual(result.returncode, 0, result.stderr)
        measurements = [row for row in rows if row['command'] == 'tuna-vm-perf']
        self.assertEqual([row['case'] for row in measurements],
                         [profile+':'+case for profile in ('diagnostic','stock') for case in ('1:gnome','1:tuna','2:tuna','2:gnome','3:gnome','3:tuna')])
        first_profile = ['perf-artifacts/gnome', 'perf-artifacts/tuna',
                    'perf-artifacts/repeat-2/tuna', 'perf-artifacts/repeat-2/gnome',
                    'perf-artifacts/repeat-3/gnome', 'perf-artifacts/repeat-3/tuna']
        expected = first_profile + [path.replace('perf-artifacts/', 'perf-artifacts/stock/', 1) for path in first_profile]
        self.assertEqual([row['out'] for row in measurements], expected)
        self.assertEqual(artifacts, sorted(path + '/controlled-command-receipt.json' for path in expected))
        self.assertEqual(sum(row['command'] == 'truncate' for row in rows), 12)
        installs = [row for row in rows if row['command'] == 'sudo' and 'bootc' in row['args']]
        self.assertEqual(len(installs), 12)
        self.assertTrue(all('install' in row['args'] and '--wipe' in row['args'] for row in installs))
        for row in measurements:
            self.assertIn('acquisition_order='+('tuna-gnome' if ':2:' in row['case'] else 'gnome-tuna'), row['meta'])
            self.assertIn('reference_kind='+('instrumented-gnome51' if row['profile']=='diagnostic' else 'distribution-stock-gnome51'), row['meta'])
            self.assertIn('observer_revision=controlled-source', row['meta'])
            expected_root='perf-artifacts' if row['profile']=='diagnostic' else 'perf-artifacts/stock'
            self.assertEqual(row['args'][row['args'].index('--reference-image')+1], expected_root+'/reference-image.json')

    def test_first_and_later_rejections_preserve_nonzero_without_replay_or_selecting_later_passes(self):
        order = [profile+':'+case for profile in ('diagnostic','stock') for case in ('1:gnome','1:tuna','2:tuna','2:gnome','3:gnome','3:tuna')]
        for failure in ('diagnostic:1:gnome', 'diagnostic:2:gnome', 'diagnostic:2:tuna','stock:1:gnome','stock:3:tuna'):
            with self.subTest(failure=failure):
                result, rows, artifacts, statuses = self.execute(failure)
                self.assertEqual(result.returncode, 9)
                failed_profile=failure.split(':',1)[0]
                expected = []
                for profile in ('diagnostic','stock'):
                    cases=[case for case in order if case.startswith(profile+':')]
                    expected.extend(cases[:cases.index(failure)+1] if profile==failed_profile else cases)
                failed=next(row for row in statuses if row['profile']==failed_profile)
                self.assertEqual(failed['exit_status'],9)
                self.assertEqual(failed['stage'],'measurement')
                self.assertFalse(failed['all_six_commands_succeeded'])
                self.assertEqual([row['case'] for row in rows if row['command'] == 'tuna-vm-perf'], expected)
                self.assertEqual(len(artifacts), len(expected))
                self.assertEqual(sum(row['command'] == 'truncate' for row in rows), len(expected))

    def test_failed_status_receipt_never_masks_original_exit_or_creates_success(self):
        result, rows, artifacts, statuses = self.execute('diagnostic:1:gnome', receipt_failure=True)
        self.assertEqual(result.returncode,9)
        self.assertEqual(statuses,[None,None])
        measurements=[row['case'] for row in rows if row['command']=='tuna-vm-perf']
        # Missing original diagnostic status forbids stock before any disk/image operation.
        self.assertEqual(measurements,['diagnostic:1:gnome'])

    def test_unknown_profile_refused_before_any_acquisition_or_artifact(self):
        with tempfile.TemporaryDirectory() as directory:
            result=subprocess.run(['bash',str(ROOT/'scripts/tuna-perf-profile-pairs'),'private-body'],cwd=directory,capture_output=True,text=True,timeout=5)
            self.assertEqual(result.returncode,2)
            self.assertEqual(list(Path(directory).iterdir()),[])
            self.assertNotIn('private-body',result.stdout+result.stderr)

    def test_own_profile_setup_failure_cannot_execute_measurement(self):
        result, rows, artifacts, statuses = self.execute(image_failure=True)
        self.assertEqual(result.returncode,17)
        self.assertEqual(artifacts,[])
        self.assertFalse(any(row['command']=='tuna-vm-perf' for row in rows))
        self.assertTrue(all((s['exit_status'],s['case_index'],s['stage'])==(17,1,'image-build') for s in statuses))
        self.assertTrue(all(not s['all_six_commands_succeeded'] for s in statuses))

    def test_stock_condition_overrides_prior_failure_but_not_cancel_or_unqualified_setup(self):
        source = (ROOT / '.github/workflows/performance-baseline.yml').read_text()
        build = source.split('      - name: Build one shared preview payload\n',1)[1].split('      - name: Measure three alternating diagnostic pairs',1)[0]
        self.assertIn('        id: shared_payload\n',build)
        # Full original package/reference/runtime guards still precede success.
        for guard in ('tuna-perf-payload.py archive', 'tuna-perf-payload.py installed', 'tuna-perf-payload.py runtime', 'reference-image.json', 'chmod 0444'):
            self.assertIn(guard,build)
        stock = source.split('      - name: Measure three alternating stock pairs\n',1)[1].split('      - uses:',1)[0]
        self.assertIn("if: ${{ !cancelled() && !inputs.export_only && steps.shared_payload.outcome == 'success' }}",stock)
        self.assertNotIn('continue-on-error',source)
        # Explicit GitHub condition truth table; original child shells execute in
        # other tests. This does not pretend to execute the Actions service.
        for cancelled,export_only,outcome,expected in ((False,False,'success',True),(True,False,'success',False),(False,False,'failure',False),(False,False,'skipped',False),(False,True,'success',False)):
            self.assertEqual(not cancelled and not export_only and outcome=='success',expected)

    def test_each_success_receipt_requires_all_six_original_commands(self):
        result,rows,artifacts,statuses=self.execute()
        self.assertEqual(result.returncode,0)
        for status in statuses:
            self.assertEqual(set(status),{'schema','profile','exit_status','case_index','repeat','desktop','stage','all_six_commands_succeeded'})
            self.assertEqual((status['exit_status'],status['case_index'],status['repeat'],status['stage']),(0,6,3,'complete'))
            self.assertTrue(status['all_six_commands_succeeded'])

    def test_failure_evidence_upload_remains_unconditional(self):
        source = (ROOT / '.github/workflows/performance-baseline.yml').read_text()
        suffix = source.split('      - name: Measure three alternating diagnostic pairs', 1)[1]
        self.assertIn('        if: always()\n', suffix)
        self.assertIn('          path: perf-artifacts\n', suffix)
        self.assertIn('- run: python3 scripts/lib/tuna-perf-repeatability-tests.py', source)

    def test_gated_stock_observer_never_records_thread_diagnostics(self):
        # #782: ~45 KiB per-second thread-diagnostic records, forwarded to the
        # serial console, stalled every GNOME session they measured.
        service = (ROOT / 'packaging/marlin/perf/tuna-perf.service').read_text()
        self.assertNotIn('--thread-diagnostics', service)
        container = (ROOT / 'packaging/marlin/perf/Containerfile').read_text()
        self.assertIn('ARG PERF_THREAD_DIAGNOSTICS=false', container)
        result, rows, artifacts, statuses = self.execute()
        self.assertEqual(result.returncode, 0, result.stderr)
        builds = [row['args'] for row in rows if row['command'] == 'sudo' and row['args'][:2] == ['podman', 'build']
                  and 'packaging/marlin/perf/Containerfile' in row['args']]
        self.assertEqual(len(builds), 12)
        self.assertTrue(all('PERF_THREAD_DIAGNOSTICS=false' in args for args in builds))
        for row in rows:
            if row['command'] == 'tuna-vm-perf':
                self.assertIn('observer_thread_diagnostics=false', row['meta'])

    def test_thread_diagnostics_are_refused_for_stock_before_any_acquisition(self):
        result, rows, artifacts, statuses = self.execute(thread_diagnostics='true')
        self.assertEqual(result.returncode, 2)
        cases = [row['case'] for row in rows if row['command'] == 'tuna-vm-perf']
        self.assertTrue(cases and all(case.startswith('diagnostic:') for case in cases))
        self.assertFalse(any(row['command'] == 'sudo' and 'localhost/marlin-tuna-preview:stock' in ' '.join(row['args'])
                             for row in rows))
        self.assertIsNone(statuses[1])
        for value in ('yes', '1', ''):
            with self.subTest(value=value):
                result, rows, artifacts, statuses = self.execute(thread_diagnostics=value)
                if value:
                    self.assertEqual(result.returncode, 2)
                    self.assertFalse(any(row['command'] == 'tuna-vm-perf' for row in rows))
                else:
                    self.assertEqual(result.returncode, 0, result.stderr)

    def test_hardware_cursor_is_off_unless_dispatched(self):
        for value in (None, 'false', 'true'):
            with self.subTest(value=value):
                result, rows, artifacts, statuses = self.execute(hw_cursor=value)
                self.assertEqual(result.returncode, 0, result.stderr)
                expected = value or 'false'
                builds = [row['args'] for row in rows if row['command'] == 'sudo' and row['args'][:2] == ['podman', 'build']
                          and 'packaging/marlin/perf/Containerfile' in row['args']]
                self.assertEqual(len(builds), 12)
                self.assertTrue(all('PERF_HW_CURSOR=' + expected in args for args in builds))
                measurements = [row for row in rows if row['command'] == 'tuna-vm-perf']
                self.assertEqual(len(measurements), 12)
                self.assertTrue(all('observer_hw_cursor=' + expected in row['meta'] for row in measurements))

    def test_other_hardware_cursor_values_are_refused_before_any_acquisition(self):
        for value in ('yes', '1', 'TRUE'):
            with self.subTest(value=value):
                result, rows, artifacts, statuses = self.execute(hw_cursor=value)
                self.assertEqual(result.returncode, 2)
                self.assertFalse(any(row['command'] in ('sudo', 'tuna-vm-perf') for row in rows))

    def test_workflow_input_and_image_keep_the_hardware_cursor_opt_in(self):
        source = (ROOT / '.github/workflows/performance-baseline.yml').read_text()
        declared = source.split('      hw_cursor:\n', 1)[1].split('permissions:', 1)[0]
        self.assertIn('        type: boolean\n        default: false\n', declared)
        for profile, following in (('diagnostic', 'Measure three alternating stock pairs'),
                                   ('stock', 'Check budgets against the paired GNOME 51 run')):
            step = source.split(f'      - name: Measure three alternating {profile} pairs\n', 1)[1].split(following, 1)[0]
            self.assertIn("          PERF_HW_CURSOR: ${{ inputs.hw_cursor && 'true' || 'false' }}\n", step)
        self.assertIn("name: marlin-performance${{ inputs.hw_cursor && '-hw-cursor' || '' }}${{ env.RUNA == 'true' && '-runa' || '' }}\n", source)
        validation = source.split('Validate compact disk export request', 1)[1].split('python3-yaml', 1)[0]
        self.assertIn('HW_CURSOR: ${{ inputs.hw_cursor }}', validation)
        for export in ('"$EXPORT_ONLY" == true', '"$EXPORT_DISK" == stock', '"$EXPORT_DISK" == diagnostic'):
            self.assertIn(export, validation.split('hw_cursor cannot be combined', 1)[0].split('HW_CURSOR" == true', 1)[1])
        session = (ROOT / 'packaging/marlin/perf/tuna-perf-session').read_text()
        self.assertNotIn('TUNA_HW_CURSOR', session)
        container = (ROOT / 'packaging/marlin/perf/Containerfile').read_text()
        self.assertIn('ARG PERF_HW_CURSOR=false\n', container)
        # Run the image's own shell fragment on a copy of the session script.
        block = 'case "$PERF_HW_CURSOR" in' + container.split('case "$PERF_HW_CURSOR" in', 1)[1].split('esac', 1)[0] + 'esac'
        for desktop, value, exported in (('tuna', 'false', False), ('gnome', 'true', False),
                                         ('tuna', 'true', True), ('tuna', 'yes', None)):
            with self.subTest(desktop=desktop, value=value), tempfile.TemporaryDirectory() as directory:
                target = Path(directory) / 'tuna-perf-session'
                target.write_text(session)
                script = block.replace('\\\n', '\n').replace('/usr/libexec/tuna-perf-session', str(target))
                result = subprocess.run(['sh', '-c', script], env=dict(
                    os.environ, DESKTOP=desktop, PAIRED_SESSION='false', PERF_HW_CURSOR=value), timeout=5)
                self.assertEqual(result.returncode == 0, exported is not None)
                changed = target.read_text()
                if exported:
                    self.assertIn('export TUNA_HW_CURSOR=1\nexec systemd-cat', changed)
                else:
                    self.assertEqual(changed, session)

    def test_runa_reaches_every_build_and_measurement_only_when_asked(self):
        for value, expected in ((None, 'false'), ('false', 'false'), ('true', 'true')):
            with self.subTest(value=value):
                result, rows, artifacts, statuses = self.execute(runa=value)
                self.assertEqual(result.returncode, 0, result.stderr)
                builds = [row['args'] for row in rows if row['command'] == 'sudo' and 'build' in row['args']]
                self.assertEqual(len(builds), 12)
                self.assertTrue(all('PERF_RUNA=' + expected in args for args in builds))
                measurements = [row for row in rows if row['command'] == 'tuna-vm-perf']
                self.assertEqual(len(measurements), 12)
                self.assertTrue(all('observer_runa=' + expected in row['meta'] for row in measurements))
        result, rows, artifacts, statuses = self.execute(runa='yes')
        self.assertEqual(result.returncode, 2)
        self.assertFalse(any(row['command'] in ('sudo', 'tuna-vm-perf') for row in rows))

    def test_a_runa_run_never_enforces_the_gtk_shells_budgets(self):
        source = (ROOT / '.github/workflows/performance-baseline.yml').read_text()
        declared = source.split('      runa:\n', 1)[1].split('permissions:', 1)[0]
        self.assertIn('        type: boolean\n        default: false\n', declared)
        self.assertEqual(source.count("          PERF_RUNA: ${{ env.RUNA }}\n"), 2)
        self.assertIn("      RUNA: ${{ (inputs.runa || github.event.schedule == '53 4 * * *') && 'true' || 'false' }}\n", source)
        self.assertIn("    - cron: '53 4 * * *'\n", source)
        self.assertIn("ENFORCE: ${{ env.RUNA != 'true' && ", source)
        self.assertIn('runa cannot be combined with a disk export', source)
        session = (ROOT / 'packaging/marlin/perf/tuna-perf-session').read_text()
        self.assertIn('\nexport TUNA_SHELL_BIN=/usr/bin/tuna-shell-gtk\n', session)
        container = (ROOT / 'packaging/marlin/perf/Containerfile').read_text()
        block = 'case "$PERF_RUNA" in' + container.split('case "$PERF_RUNA" in', 1)[1].split('esac', 1)[0] + 'esac'
        for desktop, value, default in (('tuna', 'false', False), ('gnome', 'true', False),
                                        ('tuna', 'true', True), ('tuna', 'yes', None)):
            with self.subTest(desktop=desktop, value=value), tempfile.TemporaryDirectory() as directory:
                target = Path(directory) / 'tuna-perf-session'
                target.write_text(session)
                script = (block.replace('\\\n', '\n').replace('/usr/libexec/tuna-perf-session', str(target))
                          .replace('/usr/bin/runa-tuna', '/bin/sh').replace('/usr/libexec/tuna-pinned-baseline', 'true')
                          .replace('pacman -S --needed --noconfirm vulkan-swrast', 'true'))
                result = subprocess.run(['sh', '-c', script], env=dict(
                    os.environ, DESKTOP=desktop, PAIRED_SESSION='false', PERF_RUNA=value), timeout=5)
                self.assertEqual(result.returncode == 0, default is not None)
                self.assertEqual('export TUNA_SHELL_BIN=' in target.read_text(), not default)


if __name__ == '__main__':
    unittest.main()
