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

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / 'scripts/ci-pac-job'
loader = importlib.machinery.SourceFileLoader('ci_pac_job', str(SCRIPT))
spec = importlib.util.spec_from_loader('ci_pac_job', loader)
m = importlib.util.module_from_spec(spec)
loader.exec_module(m)

# Jobs .tekton/ runs through scripts/ci-pac-job.
PAC_JOBS = sorted({match for path in (ROOT / '.tekton').glob('*.yaml')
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

    def test_steps_run_skip_and_fail_like_the_runner(self):
        with tempfile.TemporaryDirectory() as tmp:
            repo = Path(tmp)
            (repo / '.github/workflows').mkdir(parents=True)
            (repo / '.github/workflows/ci.yml').write_text(self.WORKFLOW)
            env = dict(os.environ, GIT_CONFIG_GLOBAL=os.devnull, GIT_AUTHOR_NAME='t',
                       GIT_AUTHOR_EMAIL='t@t', GIT_COMMITTER_NAME='t', GIT_COMMITTER_EMAIL='t@t')
            for command in (['git', 'init', '-q'], ['git', 'add', '.'], ['git', 'commit', '-qm', 'x']):
                subprocess.run(command, cwd=repo, check=True, env=env)
            result = subprocess.run([sys.executable, str(SCRIPT), 'demo', '--matrix', 'shard=4',
                                     '--artifacts', 'arts'], cwd=repo, env=env,
                                    capture_output=True, text=True)
            self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
            self.assertNotIn('\nmust-not-run\n', result.stdout)
            self.assertIn('skip: echo must-not-run', result.stdout)
            self.assertIn('[3/9] success', result.stdout)
            self.assertIn('[4/9] skip', result.stdout)
            self.assertEqual((repo / 'arts/logs/log.txt').read_text(), 'kept\n')
            # The unknown action is skipped: the job had already failed.
            self.assertIn('[9/9] skip', result.stdout)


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
        the job runs on GitHub's Ubuntu release."""
        for path in (ROOT / '.tekton').glob('*.yaml'):
            images = re.findall(r'image: (\S+)', path.read_text())
            self.assertIn('mirror.gcr.io/library/ubuntu:24.04', images, path.name)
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

    def test_every_clone_step_is_ci_pac_clone(self):
        """The clone step runs before the checkout exists, so each
        PipelineRun carries scripts/ci-pac-clone inline; keep them equal."""
        script = (ROOT / 'scripts/ci-pac-clone').read_text().strip()
        for path in (ROOT / '.tekton').glob('*.yaml'):
            tasks = m.load_yaml(path)['spec']['pipelineSpec']['tasks']
            for task in tasks:
                clone = [st for st in task['taskSpec']['steps'] if st['name'] == 'clone']
                self.assertEqual(len(clone), 1, f'{path.name} {task["name"]}')
                self.assertEqual(clone[0]['script'].strip(), script, f'{path.name} {task["name"]}')

    def test_every_action_of_a_pac_job_has_a_cluster_mapping(self):
        jobs = m.load_yaml(ROOT / '.github/workflows/ci.yml')['jobs']
        mapped = {'actions/checkout', 'dtolnay/rust-toolchain', 'Swatinem/rust-cache',
                  'actions/upload-artifact', 'actions/download-artifact'}
        for name in PAC_JOBS:
            for step in jobs[name]['steps']:
                uses = step.get('uses', '').split('@', 1)[0]
                if not uses or uses.startswith(('./', '$/')):
                    continue
                self.assertIn(uses, mapped, f'{name}: {uses} has no mapping in scripts/ci-pac-job')

    def test_pac_jobs_need_only_what_the_pipelinerun_provides(self):
        """No token or secret, `needs` only as --needs gives them, and
        downloads only of what a job of the same PipelineRun uploads."""
        import fnmatch
        jobs = m.load_yaml(ROOT / '.github/workflows/ci.yml')['jobs']
        for path in (ROOT / '.tekton').glob('*.yaml'):
            text = path.read_text()
            run_jobs = set(re.findall(r'scripts/ci-pac-job ([a-z0-9-]+) --', text))
            skipped = set(re.findall(r'--skip-step "([^"]+)"', text.replace("'\"'\"'", "'")))
            given = set(re.findall(r'--needs ([a-z0-9-]+)=', text))
            uploads = [str(step.get('with', {}).get('name', '')) for job in run_jobs
                       for step in jobs[job]['steps'] if 'upload-artifact' in step.get('uses', '')]
            uploads = [re.sub(r'\$\{\{.*?\}\}', '*', u) for u in uploads]
            for job in run_jobs:
                for step in jobs[job]['steps']:
                    if m.step_name(step) in skipped:
                        continue
                    blob = repr(step)
                    self.assertNotIn('secrets.', blob, f'{job}: {m.step_name(step)}')
                    for need in re.findall(r'needs\.([a-z0-9-]+)\.', blob):
                        self.assertIn(need, given, f'{path.name} {job}: needs.{need} without --needs')
                    if 'github.token' in blob:
                        self.assertIn((job, m.step_name(step)), TOKEN_OPTIONAL,
                                      f'{job}: {m.step_name(step)} needs github.token; --skip-step it')
                    if 'download-artifact' in step.get('uses', ''):
                        wanted = step['with'].get('name') or step['with'].get('pattern')
                        self.assertTrue(any(fnmatch.fnmatchcase(wanted, u) or fnmatch.fnmatchcase(u, wanted)
                                            for u in uploads),
                                        f'{path.name} {job}: downloads {wanted}, which no task uploads')
            self.assertTrue(all(any(m.step_name(st) == name for job in run_jobs for st in jobs[job]['steps'])
                                for name in skipped), f'{path.name}: --skip-step names a step that is gone')


# Steps that pass github.token but run without one on the cluster.
TOKEN_OPTIONAL = {
    # The maintained-media verification gets the base SHA; no API call.
    ('check', 'Reject stale proposed canonical media against actual main source inputs'),
    # The proof only strips GH_TOKEN from the GTK session's environment.
    ('gtk-shell', 'Prove GTK authentication transport reset callbacks'),
}


if __name__ == '__main__':
    unittest.main()
