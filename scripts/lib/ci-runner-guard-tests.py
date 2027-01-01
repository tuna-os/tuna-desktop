#!/usr/bin/env python3
"""The self-hosted runners are opt-in (docs/ci-runners.md): a same-repository
pull request reaches them with the `self-hosted` label, and the rest of the
repository's own runs only while CI_RUNNERS is `karnataka`. Fork pull
requests never reach them, and drafts and bot pull requests only with the label.

One job is the exception: gtk-shell-shard (the gtk-shell lane's shards)
always runs on the pool, because its shellcheck of the monolith proof
starves GitHub-hosted runners. Its
dedicated expression keeps the same safeguards (no fork pull requests, no
merge groups, CI_RUNNERS=hosted still keeps it hosted) and is evaluated
against its own matrix below.

Evaluates every `runs-on` expression in ci.yml for each event shape and runs
the runner image's job-started hook against the same events.
"""
import json
import os
import re
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
WORKFLOW = ROOT / '.github/workflows/ci.yml'
HOOK = ROOT / '.github/runners/image/job-started.sh'
REPO = 'tuna-os/tuna-desktop'
FORK = 'someone/tuna-desktop'
SELF_HOSTED = ('tuna-ci-24.04', 'tuna-ci-26.04')
CONTEXT = {
    'vars.CI_RUNNERS': 'ci_runners',
    'vars.CI_LIGHT_RUNNERS': 'ci_light_runners',
    'github.event_name': 'event_name',
    'github.event.pull_request.head.repo.full_name': 'head_repo',
    'github.repository': 'repository',
    'github.event.pull_request.draft': 'draft',
    'github.event.pull_request.labels.*.name': 'labels',
    'github.event.pull_request.user.login': 'author',
}
FUNCTIONS = {'contains': 'contains', 'fromJSON': 'from_json'}
BOTS = ('renovate[bot]', 'dependabot[bot]', 'hanthor-hive-agent[bot]', 'tuna-reef-hive[bot]')


def contains(haystack, needle):
    # GitHub compares strings case-insensitively; only arrays are searched here.
    return needle.lower() in [item.lower() for item in haystack or []]


def evaluate(expression, ci_runners, event_name, head_repo, draft=False, labels=(), author='hanthor',
             ci_light_runners=''):
    """GitHub expression semantics for the subset used: ==, !=, !, &&, || return
    operands; contains(array, item) and fromJSON(string)."""
    body = re.fullmatch(r'\$\{\{(.*)\}\}', expression.strip()).group(1)
    tokens = re.findall(r"'[^']*'|[A-Za-z_][\w-]*(?:\.(?:[\w-]+|\*))*|&&|\|\||==|!=|\(|\)|\S", body)
    python = []
    for token in tokens:
        if token in ('&&', '||'):
            python.append(' and ' if token == '&&' else ' or ')
        elif token == '!':
            python.append(' not ')
        elif token in ('==', '!=', '(', ')', ',') or token.startswith("'"):
            python.append(token)
        elif token in CONTEXT:
            python.append(CONTEXT[token])
        elif token in FUNCTIONS:
            python.append(FUNCTIONS[token])
        else:
            raise AssertionError(f'unexpected token {token!r} in runs-on expression')
    pull_request = event_name == 'pull_request'
    names = {'ci_runners': ci_runners, 'ci_light_runners': ci_light_runners, 'event_name': event_name, 'head_repo': head_repo, 'repository': REPO,
             'draft': draft if pull_request else None, 'labels': list(labels) if pull_request else None,
             'author': author if pull_request else None, 'contains': contains, 'from_json': json.loads}
    return eval(''.join(python), {'__builtins__': {}}, names)  # tokens are whitelisted above


def runs_on_lines():
    return [line.split('runs-on:', 1)[1].strip() for line in WORKFLOW.read_text().splitlines()
            if line.strip().startswith('runs-on:')]


def gtk_shell_runs_on():
    lines = WORKFLOW.read_text().splitlines()
    for line in lines[lines.index('  gtk-shell-shard:'):]:
        if line.strip().startswith('runs-on:'):
            return line.split('runs-on:', 1)[1].strip()
    raise AssertionError('the gtk-shell-shard job has no runs-on')


def expressions():
    found = {}
    for value in runs_on_lines():
        anchor = re.match(r'&(runner-[\w-]+) (.*)', value)
        if anchor:
            found[anchor.group(1)] = anchor.group(2)
    return found


def pool_expressions():
    """The CI_RUNNERS-routed aliases (runner-light has its own rules)."""
    return {name: value for name, value in expressions().items() if name != 'runner-light'}


class RunsOnExpression(unittest.TestCase):
    def test_every_runs_on_is_guarded_alias_or_hosted_label(self):
        anchors = expressions()
        self.assertEqual(set(anchors), {'runner-24', 'runner-26', 'runner-light'})
        gtk_shell = gtk_shell_runs_on()
        for value in runs_on_lines():
            with self.subTest(runs_on=value):
                if value.startswith('*'):
                    self.assertIn(value[1:], anchors)
                elif not value.startswith('&'):
                    if value == gtk_shell:
                        continue  # evaluated by test_gtk_shell_always_uses_the_pool
                    self.assertRegex(value, r'^ubuntu-[\w.]+$')
                    self.assertNotIn('tuna-ci', value)

    def test_gtk_shell_always_uses_the_pool(self):
        expression = gtk_shell_runs_on()
        self.assertTrue(expression.startswith('${{'))
        own, hosted = 'tuna-ci-24.04', 'ubuntu-24.04'
        cases = [
            # (CI_RUNNERS, event, head repository) -> label: the pool for
            # every repository run except a merge group, whatever the
            # variable (the old 'self-hosted' value included).
            ('', 'pull_request', REPO, own),
            ('', 'pull_request', FORK, hosted),
            ('', 'push', None, own),
            ('', 'schedule', None, own),
            ('', 'workflow_dispatch', None, own),
            ('', 'merge_group', None, hosted),
            ('karnataka', 'pull_request', REPO, own),
            ('karnataka', 'pull_request', FORK, hosted),
            ('karnataka', 'push', None, own),
            ('karnataka', 'merge_group', None, hosted),
            ('self-hosted', 'pull_request', REPO, own),
            ('self-hosted', 'push', None, own),
            # The rollback switch still wins, for every event shape.
            ('hosted', 'pull_request', REPO, hosted),
            ('hosted', 'push', None, hosted),
            ('hosted', 'merge_group', None, hosted),
        ]
        for ci_runners, event, head, label in cases:
            with self.subTest(ci_runners=ci_runners, event=event, head=head):
                result = evaluate(expression, ci_runners, event, head)
                print(f'gtk-shell: CI_RUNNERS={ci_runners or "<unset>"} {event} head={head} -> {result}')
                self.assertEqual(result, label)
                if head == FORK:
                    self.assertNotIn(result, SELF_HOSTED)
        # No draft, label or author carve-outs: a same-repository pull
        # request uses the pool whoever opened it and whatever its state.
        for draft, labels, author in ((True, (), 'hanthor'), (False, (), 'renovate[bot]'),
                                      (True, ('self-hosted',), 'hanthor')):
            with self.subTest(draft=draft, labels=labels, author=author):
                self.assertEqual(
                    evaluate(expression, '', 'pull_request', REPO, draft, labels, author), own)
                self.assertEqual(
                    evaluate(expression, 'hosted', 'pull_request', REPO, draft, labels, author),
                    hosted)

    def test_gtk_shell_opt_in_takes_only_labelled_pull_requests(self):
        expression = gtk_shell_runs_on()
        for event, head, labels, label in (
                ('pull_request', REPO, ('self-hosted',), 'tuna-ci-24.04'),
                ('pull_request', REPO, (), 'ubuntu-24.04'),
                ('pull_request', FORK, ('self-hosted',), 'ubuntu-24.04'),
                ('push', None, (), 'ubuntu-24.04'),
                ('schedule', None, (), 'ubuntu-24.04'),
                ('workflow_dispatch', None, (), 'ubuntu-24.04'),
                ('merge_group', None, (), 'ubuntu-24.04')):
            with self.subTest(event=event, head=head, labels=labels):
                self.assertEqual(evaluate(expression, 'opt-in', event, head, labels=labels), label)

    def test_light_jobs_use_the_pool_unless_forked_or_rolled_back(self):
        # select-lanes and the gates run for seconds; in the hosted queue
        # (60-120 queued runs, Dec 2026) they held every pull request's
        # required ci-gate for tens of minutes. The pool takes them for every
        # repository run whatever CI_RUNNERS, merge groups and bot or draft
        # pull requests included; a fork never; CI_LIGHT_RUNNERS=hosted
        # sends them back.
        expression = expressions()['runner-light']
        own, hosted = 'tuna-ci-24.04', 'ubuntu-24.04'
        for ci_runners in ('', 'hosted', 'karnataka'):
            cases = [
                ('pull_request', REPO, '', own),
                ('pull_request', FORK, '', hosted),
                ('push', None, '', own),
                ('schedule', None, '', own),
                ('workflow_dispatch', None, '', own),
                ('merge_group', None, '', own),
                ('pull_request', REPO, 'hosted', hosted),
                ('pull_request', FORK, 'hosted', hosted),
                ('push', None, 'hosted', hosted),
                ('merge_group', None, 'hosted', hosted),
            ]
            for event, head, light, label in cases:
                with self.subTest(ci_runners=ci_runners, event=event, head=head, light=light):
                    result = evaluate(expression, ci_runners, event, head, ci_light_runners=light)
                    self.assertEqual(result, label)
                    if head == FORK:
                        self.assertNotIn(result, SELF_HOSTED)
            for draft, labels, author in ((True, (), 'hanthor'), (False, (), 'renovate[bot]')):
                with self.subTest(ci_runners=ci_runners, draft=draft, author=author):
                    self.assertEqual(evaluate(expression, ci_runners, 'pull_request', REPO, draft, labels, author), own)
        workflow = WORKFLOW.read_text()
        for job in ('select-lanes', 'ci-gate', 'pr-gate'):
            body = workflow.split(f'\n  {job}:\n', 1)[1]
            runs_on = next(line for line in body.splitlines() if line.strip().startswith('runs-on:'))
            with self.subTest(job=job):
                self.assertIn('runner-light', runs_on)

    def test_dry_run_both_cases(self):
        for name, expression in pool_expressions().items():
            # runner-24's hosted label is ubuntu-24.04, the pool's own OS,
            # never ubuntu-latest (26.04 since late 2026).
            hosted = 'ubuntu-24.04' if name == 'runner-24' else 'ubuntu-26.04'
            own = 'tuna-ci-24.04' if name == 'runner-24' else 'tuna-ci-26.04'
            # A merge group's jobs never wait for a self-hosted slot, on
            # either alias (runner-26 jobs normally do not run in one).
            group = hosted
            group_hosted = hosted
            cases = [
                # (CI_RUNNERS, event, head repository) -> label
                # Unset: everything hosted (karnataka is opt-in).
                ('', 'pull_request', REPO, hosted),
                ('', 'pull_request', FORK, hosted),
                ('', 'push', None, hosted),
                ('', 'schedule', None, hosted),
                ('', 'merge_group', None, hosted),
                # karnataka: the repository's own runs use the pool.
                ('karnataka', 'pull_request', REPO, own),
                ('karnataka', 'pull_request', FORK, hosted),
                ('karnataka', 'push', None, own),
                ('karnataka', 'schedule', None, own),
                ('karnataka', 'merge_group', None, group),
                # The value that selected the pool before 2026-12-06 no
                # longer does, so a leftover variable cannot hold runs.
                ('self-hosted', 'pull_request', REPO, hosted),
                ('self-hosted', 'push', None, hosted),
                ('hosted', 'pull_request', REPO, hosted),
                ('hosted', 'push', None, hosted),
                ('hosted', 'merge_group', None, group_hosted),
            ]
            for ci_runners, event, head, label in cases:
                with self.subTest(alias=name, ci_runners=ci_runners, event=event, head=head):
                    result = evaluate(expression, ci_runners, event, head)
                    print(f'{name}: CI_RUNNERS={ci_runners or "<unset>"} {event} head={head} -> {result}')
                    self.assertEqual(result, label)
                    if head == FORK:
                        self.assertNotIn(result, SELF_HOSTED)

    def test_drafts_and_bots_stay_hosted_unless_labelled(self):
        for name, expression in pool_expressions().items():
            hosted = 'ubuntu-24.04' if name == 'runner-24' else 'ubuntu-26.04'
            own = 'tuna-ci-24.04' if name == 'runner-24' else 'tuna-ci-26.04'
            cases = [
                # (head repository, draft, labels, author) -> label with
                # CI_RUNNERS unset, then with CI_RUNNERS=karnataka
                (REPO, False, (), 'hanthor', hosted, own),
                (REPO, True, (), 'hanthor', hosted, hosted),
                (REPO, True, ('self-hosted',), 'hanthor', own, own),
                (REPO, False, ('self-hosted',), 'hanthor', own, own),
                (REPO, False, ('area/shell',), 'hanthor', hosted, own),
                (REPO, True, ('area/shell',), 'hanthor', hosted, hosted),
                *((REPO, False, (), bot, hosted, hosted) for bot in BOTS),
                *((REPO, False, ('self-hosted',), bot, own, own) for bot in BOTS),
                (REPO, True, ('self-hosted',), 'renovate[bot]', own, own),
                # The label never lets a fork onto the pool.
                (FORK, False, ('self-hosted',), 'hanthor', hosted, hosted),
                (FORK, True, ('self-hosted',), 'renovate[bot]', hosted, hosted),
                (FORK, False, (), 'hanthor', hosted, hosted),
            ]
            for head, draft, labels, author, unset, opted_in in cases:
                with self.subTest(alias=name, head=head, draft=draft, labels=labels, author=author):
                    self.assertEqual(evaluate(expression, '', 'pull_request', head, draft, labels, author), unset)
                    self.assertEqual(
                        evaluate(expression, 'karnataka', 'pull_request', head, draft, labels, author), opted_in)
                    # The rollback switch still wins.
                    self.assertEqual(evaluate(expression, 'hosted', 'pull_request', head, draft, labels, author),
                                     hosted)


class JobStartedHook(unittest.TestCase):
    def run_hook(self, repository, event, head=None, merge_group_ref=None):
        with tempfile.TemporaryDirectory() as tmp:
            payload = Path(tmp, 'event.json')
            body = {'pull_request': {'head': {'repo': {'full_name': head}}}} if head else {}
            if merge_group_ref is not None:
                body = {'merge_group': {'head_ref': merge_group_ref}}
            payload.write_text(json.dumps(body))
            env = dict(os.environ, GITHUB_REPOSITORY=repository, GITHUB_EVENT_NAME=event,
                       GITHUB_EVENT_PATH=str(payload), GITHUB_REF='refs/test')
            return subprocess.run(['bash', str(HOOK)], env=env, capture_output=True, text=True)

    def test_admits_own_branches(self):
        for event, head in (('pull_request', REPO), ('push', None), ('schedule', None), ('workflow_dispatch', None)):
            with self.subTest(event=event):
                self.assertEqual(self.run_hook(REPO, event, head).returncode, 0)

    def test_admits_the_merge_queues_own_branches(self):
        ref = 'refs/heads/gh-readonly-queue/main/pr-981-bca594ee91268da6b358cf5be805abc440e30a80'
        self.assertEqual(self.run_hook(REPO, 'merge_group', merge_group_ref=ref).returncode, 0)

    def test_refuses_a_merge_group_that_is_not_a_queue_branch_or_not_ours(self):
        for repository, ref in ((REPO, 'refs/heads/main'), (REPO, 'refs/heads/gh-readonly-queue'),
                                (REPO, 'refs/pull/7/merge'), (REPO, ''), (FORK, 'refs/heads/gh-readonly-queue/main/pr-1-x')):
            with self.subTest(repository=repository, ref=ref):
                result = self.run_hook(repository, 'merge_group', merge_group_ref=ref)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn('refused this job', result.stderr)
        # No merge_group object at all.
        result = self.run_hook(REPO, 'merge_group')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('refused this job', result.stderr)

    def test_refuses_forks_foreign_repositories_and_other_events(self):
        for repository, event, head in ((REPO, 'pull_request', FORK), (REPO, 'pull_request', None),
                                        (FORK, 'push', None), (REPO, 'pull_request_target', REPO),
                                        (REPO, 'issue_comment', None)):
            with self.subTest(repository=repository, event=event, head=head):
                result = self.run_hook(repository, event, head)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn('refused this job', result.stderr)


if __name__ == '__main__':
    unittest.main(verbosity=2)
