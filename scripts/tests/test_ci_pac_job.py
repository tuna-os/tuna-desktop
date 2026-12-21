#!/usr/bin/env python3
"""scripts/ci-pac-job runs ci.yml jobs on Pipelines-as-Code (.tekton/).

Its expression evaluator must agree with GitHub's on the expressions ci.yml
uses, a job must run, skip and fail its steps as the Actions runner would,
and every action the PaC-run jobs use must have a cluster mapping, so an
edit to ci.yml cannot silently break tuna-check.
"""
import importlib.machinery
import importlib.util
import os
import re
import subprocess
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / 'scripts/ci-pac-job'
loader = importlib.machinery.SourceFileLoader('ci_pac_job', str(SCRIPT))
spec = importlib.util.spec_from_loader('ci_pac_job', loader)
m = importlib.util.module_from_spec(spec)
loader.exec_module(m)

# Jobs .tekton/ runs through scripts/ci-pac-job, plus check: it runs on
# GitHub now, but a restored .tekton/check.yaml must still be able to run it
# on the cluster (the rollback path).
PAC_JOBS = sorted({'check'} | {match for path in (ROOT / '.tekton').glob('*.yaml')
                               for match in re.findall(r'scripts/ci-pac-job ([a-z0-9-]+) --', path.read_text())})


def evaluate(text, status='success', **contexts):
    base = {'github': {'event_name': 'pull_request', 'sha': 'abc',
                       'event': {'pull_request': {'head': {'sha': 'head'}}, 'before': None}},
            'matrix': {'shard': 3}, 'steps': {}, 'env': {}}
    base.update(contexts)
    return m.Evaluator(base, lambda: status).evaluate(text)


def condition(text, status='success', **contexts):
    base = {'github': {'event_name': 'pull_request'}, 'matrix': {'shard': 3}, 'steps': {}}
    base.update(contexts)
    return m.condition(text, m.Evaluator(base, lambda: status))


class Expressions(unittest.TestCase):
    def test_or_returns_the_first_truthy_operand(self):
        self.assertEqual(evaluate('github.event.pull_request.head.sha || github.sha'), 'head')
        self.assertEqual(evaluate('github.event.merge_group.base_sha || github.event.before || github.sha'), 'abc')

    def test_comparisons_are_loose(self):
        self.assertIs(evaluate("matrix.shard == 3"), True)
        self.assertIs(evaluate("matrix.shard == '3'"), True)
        self.assertIs(evaluate("github.event_name == 'PULL_REQUEST'"), True)
        self.assertIs(evaluate("github.event_name != 'pull_request'"), False)

    def test_functions(self):
        self.assertIs(evaluate("contains(fromJSON('[\"pull_request\", \"merge_group\"]'), github.event_name)"), True)
        self.assertEqual(evaluate("contains(fromJSON('[\"push\"]'), github.event_name) && 7 || 14"), 14)
        self.assertIs(evaluate("startsWith('gh-readonly-queue/main/x', 'gh-readonly-queue/')"), True)
        self.assertEqual(evaluate("format('{0}-{1}', 'a', 2)"), 'a-2')

    def test_status_functions_replace_the_implicit_success(self):
        self.assertTrue(condition(None))
        self.assertFalse(condition(None, status='failure'))
        self.assertFalse(condition('matrix.shard == 3', status='failure'))
        self.assertTrue(condition('${{ matrix.shard == 3 && always() }}', status='failure'))
        self.assertTrue(condition('${{ !cancelled() }}', status='failure'))
        self.assertTrue(condition("${{ failure() || github.event_name != 'pull_request' }}", status='failure'))
        self.assertFalse(condition("${{ failure() || github.event_name != 'pull_request' }}"))
        steps = {'proof-binaries': {'outcome': 'success'}}
        self.assertTrue(condition("${{ matrix.shard == 3 && !cancelled() && steps.proof-binaries.outcome == 'success' }}",
                                  steps=steps))

    def test_render_substitutes_embedded_expressions(self):
        evaluator = m.Evaluator({'matrix': {'shard': 2}, 'runner': {'temp': '/t'}}, lambda: 'success')
        self.assertEqual(m.render('${{ runner.temp }}/shard-${{ matrix.shard }}', evaluator), '/t/shard-2')

    def test_unknown_syntax_is_an_error_not_false(self):
        with self.assertRaises(m.ExpressionError):
            evaluate("hashFiles('Cargo.lock')")
        with self.assertRaises(m.ExpressionError):
            evaluate("github.sha ==")


class FileCommands(unittest.TestCase):
    def test_key_values_and_heredocs(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / 'out'
            path.write_text('a=1\nb<<EOF\nx=y\nz\nEOF\nc=d=e\n')
            self.assertEqual(m.read_file_commands(path), {'a': '1', 'b': 'x=y\nz', 'c': 'd=e'})


class RunsAJob(unittest.TestCase):
    WORKFLOW = textwrap.dedent('''\
        on: {pull_request: {}}
        env: {TOP: top}
        jobs:
          demo:
            runs-on: ubuntu-24.04
            env: {SHARD: '${{ matrix.shard }}'}
            steps:
              - uses: actions/checkout@v7.0.1
              - id: first
                run: |
                  echo "value=$TOP-$SHARD-$GITHUB_EVENT_NAME" >> "$GITHUB_OUTPUT"
                  echo "LATER=yes" >> "$GITHUB_ENV"
              - run: test "${{ steps.first.outputs.value }}" = top-4-pull_request && test "$LATER" = yes
              - if: matrix.shard == 5
                run: exit 1
              - id: broken
                run: exit 3
              - run: echo must-not-run
              - if: ${{ !cancelled() && steps.broken.outcome == 'failure' }}
                run: mkdir -p out && echo kept > out/log.txt
              - if: always()
                uses: actions/upload-artifact@v7.0.2
                with: {name: logs, path: out/}
              - uses: someone/unknown-action@v1
        ''')

    def run_demo(self, repo, workflow, files=()):
        (repo / '.github/workflows').mkdir(parents=True)
        (repo / '.github/workflows/ci.yml').write_text(workflow)
        for path, text in files:
            (repo / path).parent.mkdir(parents=True, exist_ok=True)
            (repo / path).write_text(text)
        env = dict(os.environ, GIT_CONFIG_GLOBAL=os.devnull, GIT_AUTHOR_NAME='t',
                   GIT_AUTHOR_EMAIL='t@t', GIT_COMMITTER_NAME='t', GIT_COMMITTER_EMAIL='t@t')
        for command in (['git', 'init', '-q'], ['git', 'add', '.'], ['git', 'commit', '-qm', 'x']):
            subprocess.run(command, cwd=repo, check=True, env=env)
        return subprocess.run([sys.executable, str(SCRIPT), 'demo', '--matrix', 'shard=4',
                               '--artifacts', 'arts'], cwd=repo, env=env,
                              capture_output=True, text=True, timeout=60)

    def test_steps_run_skip_and_fail_like_the_runner(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            result = self.run_demo(repo, self.WORKFLOW)
            self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
            self.assertNotIn('\nmust-not-run\n', result.stdout)
            self.assertIn('skip: echo must-not-run', result.stdout)
            self.assertIn('[3/9] success', result.stdout)
            self.assertIn('[4/9] skip', result.stdout)
            self.assertEqual((repo / 'arts/logs/log.txt').read_text(), 'kept\n')
            # The unknown action is skipped: the job had already failed.
            self.assertIn('[9/9] skip', result.stdout)

    @staticmethod
    def workflow(*steps):
        return 'on: {pull_request: {}}\njobs:\n  demo:\n    steps:\n' + ''.join(
            textwrap.indent(textwrap.dedent(step), '      ') for step in steps)

    def test_a_failed_job_ends_with_the_failing_step_and_its_error(self):
        """Pipelines-as-Code puts only the log's last 40 lines in the GitHub
        check: neither cache statistics nor skip lines may displace the error."""
        workflow = self.workflow(
            '''\
            - name: Allowed to fail
              continue-on-error: true
              run: echo harmless >&2; exit 1
            ''', '''\
            - name: Run the tests
              run: |
                seq -f 'noise %g' 500
                echo 'error: the real failure' >&2
                exit 3
            ''', *['- run: echo later\n'] * 60, '''\
            - name: Cache statistics
              if: always()
              run: seq -f 'sccache stat %g' 50; exit 1
            ''')
        with tempfile.TemporaryDirectory() as tmp:
            result = self.run_demo(Path(tmp), workflow)
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        lines = result.stdout.splitlines()
        self.assertEqual(lines[-2:], ['error: the real failure', '::error::exit status 3'])
        header = '=== demo failed at step [2/63] Run the tests; its last lines:'
        self.assertIn(header, lines[-40:])
        self.assertLess(lines.index('sccache stat 50'), lines.index(header))
        # The step's output still streams once, in full, where it ran.
        self.assertEqual(lines.count('noise 1'), 1)

    def test_a_failure_inside_a_composite_action_names_both_steps(self):
        action = textwrap.dedent('''\
            runs:
              using: composite
              steps:
                - {name: Inner, shell: bash, run: echo inner error; exit 1}
                - {name: After, shell: bash, run: echo after}
            ''')
        with tempfile.TemporaryDirectory() as tmp:
            result = self.run_demo(Path(tmp), self.workflow('- {name: Outer, uses: ./act}\n'),
                                   [('act/action.yml', action)])
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertEqual(result.stdout.splitlines()[-3:],
                         ['=== demo failed at step [1/1] Outer > [1/2] Inner; its last lines:',
                          'inner error', '::error::exit status 1'])

    def test_a_process_left_running_does_not_hold_up_the_job(self):
        with tempfile.TemporaryDirectory() as tmp:
            result = self.run_demo(Path(tmp), self.workflow(
                '- run: sleep 20 & echo $! > pid\n',
                '- run: kill "$(cat pid)"\n'))
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertNotIn('failed at step', result.stdout)


class TargetSlotCap(unittest.TestCase):
    def slot_survives(self, gigabytes):
        """Take a slot whose target directory measures `gigabytes` at the
        default cap; whether what it held is still there."""
        with tempfile.TemporaryDirectory() as tmp:
            job = SimpleNamespace(cache=Path(tmp), slot_locks=[])
            built = Path(tmp) / 'target/check/slot0/built'
            built.parent.mkdir(parents=True)
            built.touch()
            env = {name: value for name, value in os.environ.items() if not name.startswith('CI_PAC_')}
            with mock.patch.dict(os.environ, env, clear=True), \
                    mock.patch.object(m, 'directory_bytes', return_value=gigabytes * 2**30):
                slot = m.Job.take_slot(job, 'check')
            for handle in job.slot_locks:
                handle.close()
            self.assertEqual(slot, built.parent)
            return built.exists()

    def test_a_slot_one_run_filled_is_kept(self):
        """A run with full debuginfo writes 39-43 GB; a cap below that wipes
        the slot every time, so every run builds cold (#2154)."""
        self.assertTrue(self.slot_survives(40))
        self.assertTrue(self.slot_survives(43))

    def test_a_slot_past_the_cap_is_wiped(self):
        self.assertFalse(self.slot_survives(65))


class Reaper(unittest.TestCase):
    def test_a_killed_orphan_is_reaped_not_left_a_zombie(self):
        script = textwrap.dedent('''\
            member=$(sh -c 'sleep 30 >/dev/null & echo $!')
            kill "$member"
            for _ in $(seq 200); do
              state=$(sed 's/.*) //' "/proc/$member/stat" 2>/dev/null | cut -c1)
              [ -z "$state" ] && exit 0
              sleep 0.01
            done
            echo "orphan $member still $state" >&2
            exit 1
            ''')
        result = subprocess.run([sys.executable, str(SCRIPT), '--reap', 'bash', '-c', script],
                                capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_the_command_status_passes_through(self):
        status = subprocess.run([sys.executable, str(SCRIPT), '--reap', 'sh', '-c', 'exit 7']).returncode
        self.assertEqual(status, 7)


class WorkflowSync(unittest.TestCase):
    def test_tekton_runs_ci_jobs(self):
        self.assertIn('check', PAC_JOBS)
        jobs = m.load_yaml(ROOT / '.github/workflows/ci.yml')['jobs']
        for name in PAC_JOBS:
            self.assertIn(name, jobs)
            self.assertNotIn('container', jobs[name])
            self.assertNotIn('uses', jobs[name])

    def test_tekton_pulls_through_the_registry_cache(self):
        """Runs may land on any node: no node-local or Docker Hub image, and
        the job runs in .tekton/ci-image (GitHub's Ubuntu release), pinned."""
        for path in (ROOT / '.tekton').glob('*.yaml'):
            images = re.findall(r'image: (\S+)', path.read_text())
            self.assertTrue(any(image.startswith('ghcr.io/tuna-os/tuna-desktop-ci:latest@sha256:')
                                for image in images), path.name)
            for image in images:
                self.assertTrue(image.startswith(('mirror.gcr.io/', 'ghcr.io/', 'quay.io/')), image)

    def test_bootstrap_installs_the_runner_images_packages(self):
        script = ROOT / 'scripts/ci-pac-bootstrap'
        body = script.read_text()
        function = body[body.index('packages() {'):body.index('\n}\n', body.index('packages() {')) + 3]
        result = subprocess.run(['bash', '-c', 'set -euo pipefail\ncontainerfile=.github/runners/image/Containerfile\n'
                                 'exclude=" podman gh "\n' + function + 'packages'],
                                cwd=ROOT, capture_output=True, text=True, check=True)
        packages = result.stdout.split()
        for name in ('sudo', 'git', 'xvfb', 'libgtk-4-dev', 'python3-yaml', 'xdg-desktop-portal-gtk'):
            self.assertIn(name, packages)
        # 26.04-only packages (Ubuntu 24.04 builds gtk4-layer-shell itself).
        self.assertNotIn('libgtk4-layer-shell-dev', packages)
        self.assertNotIn('podman', packages)

    def test_every_action_of_a_pac_job_has_a_cluster_mapping(self):
        jobs = m.load_yaml(ROOT / '.github/workflows/ci.yml')['jobs']
        mapped = {'actions/checkout', 'dtolnay/rust-toolchain', 'Swatinem/rust-cache',
                  'actions/upload-artifact'}
        for name in PAC_JOBS:
            for step in jobs[name]['steps']:
                uses = step.get('uses', '').split('@', 1)[0]
                if not uses or uses.startswith(('./', '$/')):
                    continue
                self.assertIn(uses, mapped, f'{name}: {uses} has no mapping in scripts/ci-pac-job')

    def test_pac_jobs_need_no_token_or_other_jobs(self):
        """A job whose steps need github.token or another job's artifacts
        cannot run on the cluster: it has no token and no artifact store."""
        jobs = m.load_yaml(ROOT / '.github/workflows/ci.yml')['jobs']
        for name in PAC_JOBS:
            text = repr(jobs[name]['steps'])
            self.assertNotIn('download-artifact', text, name)
            self.assertNotIn('needs.', text, name)
            self.assertNotIn('secrets.', text, name)
            for match in re.findall(r'\$\{\{[^}]*github\.token[^}]*\}\}', text):
                # Allowed only where the step works without one.
                self.assertIn(name, TOKEN_OPTIONAL, f'{name} uses {match}')


# Jobs whose github.token use is optional on the cluster: check's
# maintained-media verification gets the base SHA and never calls the API.
TOKEN_OPTIONAL = {'check'}


if __name__ == '__main__':
    unittest.main()
