"""CG-152: issue identifiers are allocated and checked across branches."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / 'scripts/issue.py'

REGISTRY = """## Issues

| Issue | Priority | Status | Finding |
|---|---|---|---|
| [CG-1](CG-1.md) | P2 | Resolved | Original defect |

Next available identifier: **CG-2**.
"""


def run(root, *args):
    # `root` is the records repository, checked out at docs/private/ of a checkout.
    env = dict(os.environ, COGNIGRAPH_ROOT=str(root.parents[1]))
    result = subprocess.run([sys.executable, str(SCRIPT), *args], cwd=root, env=env,
                            text=True, capture_output=True)
    return result.returncode, result.stdout, result.stderr


def git(root, *args):
    return subprocess.run(['git', *args], cwd=root, check=True, capture_output=True, text=True).stdout


class IssuesAcrossBranches(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.root = Path(self._tmp.name) / 'code/docs/private'
        self.issues = self.root / 'issues'
        self.issues.mkdir(parents=True)
        (self.issues / 'CG-1.md').write_text('# CG-1: Original defect\n\n- Status: Resolved\n- Priority: P2\n')
        (self.issues / 'README.md').write_text(REGISTRY)
        # As in the real repository: the allocator's lock file is not tracked.
        (self.root / '.gitignore').write_text('/issues/.registry.lock\n')
        git(self.root, 'init', '-q', '-b', 'main')
        git(self.root, 'config', 'user.email', 't@t')
        git(self.root, 'config', 'user.name', 't')
        self.commit('init')

    def tearDown(self):
        self._tmp.cleanup()

    def commit(self, message):
        git(self.root, 'add', '-A')
        git(self.root, 'commit', '-qm', message)

    def new(self, title, *extra):
        code, out, err = run(self.root, 'new', title, *extra)
        self.assertEqual(code, 0, out + err)
        return out

    def check(self):
        code, out, err = run(self.root, 'check')
        report = json.loads(out)
        self.assertEqual(code, 1 if report['errors'] else 0, err)
        return report

    def registry(self):
        return (self.issues / 'README.md').read_text()

    def branch_with_issue(self, branch, title, *extra, base='main'):
        """Allocate one issue on a new branch cut from `base`, then return to main."""
        git(self.root, 'checkout', '-q', '-b', branch, base)
        self.new(title, *extra)
        self.commit(f'{branch}: {title}')
        git(self.root, 'checkout', '-q', 'main')

    def hand_written(self, branch, n, title):
        """What the old allocator produced: an issue that ignores other branches."""
        git(self.root, 'checkout', '-q', '-b', branch, 'main')
        (self.issues / f'CG-{n}.md').write_text(f'# CG-{n}: {title}\n\n- Status: Open\n- Priority: P2\n')
        text = self.registry().replace(
            '\nNext available', f'| [CG-{n}](CG-{n}.md) | P2 | Open | {title} |\n\nNext available')
        (self.issues / 'README.md').write_text(
            text.replace(f'**CG-{n}**', f'**CG-{n + 1}**').replace('|\n\n| [CG', '|\n| [CG'))
        self.commit(f'{branch}: hand-written CG-{n}')
        git(self.root, 'checkout', '-q', 'main')

    def test_an_identifier_held_by_another_branch_is_not_allocated_again(self):
        self.branch_with_issue('a', 'Found on a', '--priority', 'P1', '--area', 'Server')
        self.assertFalse((self.issues / 'CG-2.md').exists())
        report = self.check()
        self.assertEqual(report['errors'], [])
        self.assertEqual(report['held_on_other_branches'], {'CG-2': 'a'})
        self.assertEqual(run(self.root, 'next')[1].strip(), 'CG-3')

        git(self.root, 'checkout', '-q', '-b', 'b')
        out = self.new('Found on b')
        self.assertIn('reserved CG-2 from a', out)
        self.assertIn('created docs/private/issues/CG-3.md', out)
        # The reservation is a's own record and row, so both branches agree.
        self.assertEqual((self.issues / 'CG-2.md').read_text(), git(self.root, 'show', 'a:issues/CG-2.md'))
        self.assertTrue((self.issues / 'CG-3.md').read_text().startswith('# CG-3: Found on b\n'))
        registry = self.registry()
        self.assertLess(registry.index('| [CG-2](CG-2.md) | P1 | Open | Found on a |'),
                        registry.index('| [CG-3](CG-3.md) | P2 | Open | Found on b |'))
        self.assertIn('Next available identifier: **CG-4**.', registry)
        report = self.check()
        self.assertEqual(report['errors'], [])
        self.assertEqual(report['held_on_other_branches'], {})
        # A second issue on b does not reserve anything twice.
        self.assertNotIn('reserved', self.new('Also on b'))
        self.assertEqual(self.check()['issues'], 4)

    def test_the_reservation_is_the_original_record_even_after_the_branch_moved_on(self):
        self.branch_with_issue('a', 'Found on a')
        git(self.root, 'checkout', '-q', 'a')
        issue = self.issues / 'CG-2.md'
        original = issue.read_text()
        issue.write_text(original.replace('- Status: Open', '- Status: Resolved') + '\n## Resolution\n\nFixed.\n')
        (self.issues / 'README.md').write_text(self.registry().replace('| P2 | Open | Found on a |',
                                                                      '| P2 | Resolved | Found on a |'))
        self.commit('a: resolve')
        self.assertEqual(self.check()['errors'], [])
        git(self.root, 'checkout', '-q', 'main')
        self.new('Found on main')
        # The fix lives on a; here the ticket is still open.
        self.assertEqual((self.issues / 'CG-2.md').read_text(), original)
        self.assertIn('| [CG-2](CG-2.md) | P2 | Open | Found on a |', self.registry())
        self.assertEqual(self.check()['errors'], [])
        # Merging a conflicts on the ticket both sides added. The branch that
        # owns the ticket wins the file, this side keeps its rows, and check
        # names what is left to reconcile.
        self.commit('main: CG-3')
        merge = subprocess.run(['git', 'merge', '-q', 'a', '-m', 'merge a'],
                               cwd=self.root, capture_output=True, text=True)
        self.assertNotEqual(merge.returncode, 0)
        git(self.root, 'checkout', '--theirs', 'issues/CG-2.md')
        git(self.root, 'checkout', '--ours', 'issues/README.md')
        self.assertEqual((self.issues / 'CG-2.md').read_text(), git(self.root, 'show', 'a:issues/CG-2.md'))
        self.assertEqual(self.check()['errors'], ["CG-2: file status 'Resolved' but registry says 'Open'"])
        (self.issues / 'README.md').write_text(self.registry().replace('| P2 | Open | Found on a |',
                                                                      '| P2 | Resolved | Found on a |'))
        self.commit('merge a')
        report = self.check()
        self.assertEqual((report['errors'], report['held_on_other_branches'], report['issues']), ([], {}, 3))

    def test_merging_the_other_branch_ends_the_reservation(self):
        self.branch_with_issue('a', 'Found on a')
        git(self.root, 'merge', '-q', '--no-ff', 'a', '-m', 'merge a')
        report = self.check()
        self.assertEqual((report['errors'], report['held_on_other_branches']), ([], {}))
        self.assertEqual(run(self.root, 'next')[1].strip(), 'CG-3')
        self.assertIn('created docs/private/issues/CG-3.md', self.new('After the merge'))
        self.assertEqual(self.check()['errors'], [])

    def test_remote_tracking_branches_and_a_detached_head_count(self):
        self.branch_with_issue('a', 'Found on a')
        clone = Path(self._tmp.name) / 'clone/docs/private'
        git(Path(self._tmp.name), 'clone', '-q', '--branch', 'main', self.root.as_uri(), str(clone))
        self.assertEqual(git(clone, 'branch', '--list').split(), ['*', 'main'])
        self.assertEqual(run(clone, 'next')[1].strip(), 'CG-3')
        code, out, _ = run(clone, 'check')
        self.assertEqual((code, json.loads(out)['held_on_other_branches']), (0, {'CG-2': 'origin/a'}))
        # CI checks out a commit, not a branch.
        git(clone, 'checkout', '-q', '--detach', 'origin/main')
        self.assertEqual(run(clone, 'next')[1].strip(), 'CG-3')
        self.assertEqual(run(clone, 'check')[0], 0)
        git(clone, 'checkout', '-q', '--detach', 'origin/a')
        code, out, _ = run(clone, 'check')
        self.assertEqual((code, json.loads(out)['held_on_other_branches']), (0, {}))
        # A branch that is gone no longer holds anything.
        git(clone, 'checkout', '-q', 'main')
        git(clone, 'update-ref', '-d', 'refs/remotes/origin/a')
        self.assertEqual(run(clone, 'next')[1].strip(), 'CG-2')

    def test_one_identifier_under_two_titles_fails_on_both_branches(self):
        self.hand_written('a', 2, 'Alpha')
        self.hand_written('b', 2, 'Beta')
        for here, there, mine, theirs in (('a', 'b', 'Alpha', 'Beta'), ('b', 'a', 'Beta', 'Alpha')):
            git(self.root, 'checkout', '-q', here)
            errors = self.check()['errors']
            self.assertEqual(len(errors), 1, errors)
            self.assertIn(f"CG-2: {there} holds this identifier under another title "
                          f"('{theirs}' there, '{mine}' here)", errors[0])
        # A branch that holds neither is told as well, and cannot allocate.
        git(self.root, 'checkout', '-q', 'main')
        errors = self.check()['errors']
        self.assertEqual(len(errors), 1, errors)
        self.assertIn('holds this identifier under another title', errors[0])
        before = self.registry()
        code, out, err = run(self.root, 'new', 'Blocked')
        self.assertNotEqual(code, 0)
        self.assertIn('CG-2 is held under different titles on other branches (Alpha / Beta)', err)
        self.assertEqual(self.registry(), before)
        self.assertEqual(sorted(p.name for p in self.issues.iterdir() if p.name.startswith('CG-')), ['CG-1.md'])
        self.assertEqual(run(self.root, 'next')[1].strip(), 'CG-3')

    def test_the_same_record_on_two_branches_is_one_reservation(self):
        self.branch_with_issue('a', 'Found on a')
        git(self.root, 'branch', 'copy-of-a', 'a')
        self.branch_with_issue('c', 'Found on c', base='a')
        # c holds CG-2 through a's history and CG-3 on its own.
        self.assertEqual(self.check()['held_on_other_branches'], {'CG-2': 'a, c, copy-of-a', 'CG-3': 'c'})
        out = self.new('Found on main')
        self.assertEqual(out.count('reserved'), 2, out)
        self.assertIn('created docs/private/issues/CG-4.md', out)
        rows = [line for line in self.registry().splitlines() if line.startswith('| [CG-')]
        self.assertEqual([row.split(']')[0] for row in rows], ['| [CG-1', '| [CG-2', '| [CG-3', '| [CG-4'])
        self.assertEqual(self.check()['errors'], [])

    def test_a_malformed_record_on_another_branch_is_not_copied(self):
        git(self.root, 'checkout', '-q', '-b', 'a')
        (self.issues / 'CG-2.md').write_text('# CG-2: No priority line\n\n- Status: Open\n')
        self.commit('a: malformed')
        git(self.root, 'checkout', '-q', 'main')
        before = self.registry()
        code, _, err = run(self.root, 'new', 'Blocked')
        self.assertNotEqual(code, 0)
        self.assertIn('CG-2 on a is not a well-formed issue record', err)
        self.assertEqual(self.registry(), before)
        self.assertFalse((self.issues / 'CG-2.md').exists())

    def test_an_untracked_copy_of_a_held_identifier_is_left_alone(self):
        self.branch_with_issue('a', 'Found on a')
        self.branch_with_issue('c', 'Found on c', base='a')
        # CG-3 exists here untracked, so only CG-2 is missing; the allocator
        # takes CG-4 and must not touch the file it did not create.
        (self.issues / 'CG-3.md').write_text('# CG-3: Found on c\n\n- Status: Open\n- Priority: P2\n')
        out = self.new('Found on main')
        self.assertIn('reserved CG-2 from a', out)
        self.assertNotIn('reserved CG-3', out)
        self.assertEqual((self.issues / 'CG-3.md').read_text(),
                         '# CG-3: Found on c\n\n- Status: Open\n- Priority: P2\n')
        self.assertTrue((self.issues / 'CG-4.md').is_file())

    def test_a_checkout_behind_the_integration_branch_must_catch_up_first(self):
        git(self.root, 'branch', 'old')
        self.branch_with_issue('a', 'Found on a')
        # main reserves a's CG-2 and takes CG-3, so main now holds both.
        self.new('Found on main')
        self.commit('main: CG-3')
        git(self.root, 'checkout', '-q', 'old')
        self.assertEqual(run(self.root, 'next')[1].strip(), 'CG-4')
        report = self.check()
        self.assertEqual(report['errors'], [])
        self.assertEqual(sorted(report['held_on_other_branches']), ['CG-2', 'CG-3'])
        before = self.registry()
        code, out, err = run(self.root, 'new', 'Found on old')
        self.assertNotEqual(code, 0)
        self.assertIn('behind the integration branch, which already holds CG-2 to CG-3 (2 issues)', err)
        self.assertNotIn('reserved', out)
        self.assertEqual(self.registry(), before)
        self.assertEqual(sorted(p.name for p in self.issues.iterdir() if p.name.startswith('CG-')), ['CG-1.md'])
        # Up to date, it allocates with nothing left to reserve.
        git(self.root, 'merge', '-q', 'main', '-m', 'catch up')
        out = self.new('Found on old')
        self.assertNotIn('reserved', out)
        self.assertIn('created docs/private/issues/CG-4.md', out)
        self.assertEqual(self.check()['errors'], [])

    def test_a_remote_integration_branch_counts_and_a_lookalike_name_does_not(self):
        git(self.root, 'branch', 'old')
        self.new('Found on main')
        self.commit('main: CG-2')
        clone = Path(self._tmp.name) / 'clone/docs/private'
        git(Path(self._tmp.name), 'clone', '-q', '--branch', 'old', self.root.as_uri(), str(clone))
        self.assertEqual(git(clone, 'branch', '--list').split(), ['*', 'old'])
        code, _, err = run(clone, 'new', 'Found in the clone')
        self.assertNotEqual(code, 0)
        self.assertIn('already holds CG-2 (1 issue)', err)
        self.assertFalse((clone / 'issues/CG-2.md').exists())
        # `feature/main` is an ordinary branch whatever its last component.
        git(self.root, 'checkout', '-q', 'old')
        git(self.root, 'branch', '-m', 'main', 'feature/main')
        out = self.new('Found on old')
        self.assertIn('reserved CG-2 from feature/main', out)
        self.assertIn('created docs/private/issues/CG-3.md', out)

    def test_parallel_allocators_reserve_once(self):
        self.branch_with_issue('a', 'Found on a')
        env = dict(os.environ, COGNIGRAPH_ROOT=str(self.root.parents[1]))
        jobs = [subprocess.Popen([sys.executable, str(SCRIPT), 'new', f'Parallel {i}'], cwd=self.root,
                                 env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
                for i in range(6)]
        outputs = []
        for job in jobs:
            out, err = job.communicate(timeout=60)
            self.assertEqual(job.returncode, 0, out + err)
            outputs.append(out)
        self.assertEqual(sum(out.count('reserved CG-2') for out in outputs), 1, outputs)
        report = self.check()
        self.assertEqual((report['errors'], report['issues']), ([], 8))


if __name__ == '__main__':
    unittest.main()
