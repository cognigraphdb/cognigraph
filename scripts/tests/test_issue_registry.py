"""Regression coverage for issue identifier allocation and the overwrite guard."""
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
| [CG-1](CG-1.md) | P2 | Open | Original defect |

Next available identifier: **CG-2**.
"""
ROW = '| [CG-1](CG-1.md) | P2 | Open | Original defect |\n'


def run(root, *args):
    # `root` is the records repository, checked out at docs/private/ of a checkout.
    env = dict(os.environ, COGNIGRAPH_ROOT=str(root.parents[1]))
    result = subprocess.run([sys.executable, str(SCRIPT), *args], cwd=root, env=env,
                            text=True, capture_output=True)
    return result.returncode, result.stdout, result.stderr


def errors(stdout):
    return json.loads(stdout)['errors']


class IssueRegistry(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.root = Path(self._tmp.name) / 'code/docs/private'
        issues = self.root / 'issues'
        issues.mkdir(parents=True)
        (issues / 'CG-1.md').write_text('# CG-1: Original defect\n\n- Status: Open\n- Priority: P2\n')
        (issues / 'README.md').write_text(REGISTRY)
        for cmd in (['git', 'init', '-q'], ['git', 'config', 'user.email', 't@t'],
                    ['git', 'config', 'user.name', 't'], ['git', 'add', '-A'],
                    ['git', 'commit', '-qm', 'init']):
            subprocess.run(cmd, cwd=self.root, check=True, capture_output=True)

    def tearDown(self):
        self._tmp.cleanup()

    def test_clean_tree_passes(self):
        code, out, err = run(self.root, 'check')
        self.assertEqual(code, 0, err)
        self.assertEqual(errors(out), [])

    def test_overwriting_a_committed_issue_fails(self):
        (self.root / 'issues/CG-1.md').write_text('# CG-1: Something new\n\n- Status: Open\n')
        code, out, _ = run(self.root, 'check')
        self.assertEqual(code, 1)
        self.assertTrue(any('title changed from the committed record' in e for e in errors(out)))

    def test_hand_written_file_without_row_fails(self):
        (self.root / 'issues/CG-2.md').write_text('# CG-2: Hand written\n\n- Status: Open\n')
        code, out, _ = run(self.root, 'check')
        self.assertEqual(code, 1)
        self.assertTrue(any('no registry row' in e for e in errors(out)))

    def set_status(self, status):
        (self.root / 'issues/CG-1.md').write_text(
            f'# CG-1: Original defect\n\n- Status: {status}\n- Priority: P2\n')

    def test_a_finished_ticket_is_flagged_until_its_row_is_removed(self):
        registry = self.root / 'issues/README.md'
        for status in ('Resolved', 'Closed without change'):
            registry.write_text(REGISTRY)
            self.set_status(status)
            code, out, _ = run(self.root, 'check')
            self.assertEqual(code, 1)
            self.assertEqual(errors(out), [f'CG-1: {status} tickets are not listed in the registry; remove its row'])
            registry.write_text(REGISTRY.replace(ROW, ''))
            code, out, err = run(self.root, 'check')
            self.assertEqual(code, 0, out + err)
            report = json.loads(out)
            self.assertEqual((report['errors'], report['issues'], report['registry_rows']), ([], 1, 0))
            # Leaving the registry frees neither the identifier nor the title.
            self.assertEqual(run(self.root, 'next')[1].strip(), 'CG-2')

    def test_a_finished_ticket_keeps_its_committed_title_without_a_row(self):
        self.set_status('Resolved')
        (self.root / 'issues/README.md').write_text(REGISTRY.replace(ROW, ''))
        subprocess.run(['git', 'commit', '-qam', 'resolve'], cwd=self.root, check=True)
        issue = self.root / 'issues/CG-1.md'
        issue.write_text(issue.read_text().replace('Original defect', 'Reused identity'))
        code, out, _ = run(self.root, 'check')
        self.assertEqual(code, 1)
        self.assertTrue(any('title changed from the committed record' in e for e in errors(out)))

    def test_tickets_still_in_flight_keep_their_rows(self):
        registry = self.root / 'issues/README.md'
        for status in ('In progress', 'Blocked'):
            self.set_status(status)
            registry.write_text(REGISTRY.replace('| Open |', f'| {status} |'))
            code, out, err = run(self.root, 'check')
            self.assertEqual(code, 0, out + err)
            registry.write_text(REGISTRY.replace(ROW, ''))
            code, out, _ = run(self.root, 'check')
            self.assertEqual(code, 1)
            self.assertEqual(errors(out), ['CG-1.md: no registry row in issues/README.md'])

    def test_new_works_once_every_ticket_is_finished(self):
        self.set_status('Resolved')
        (self.root / 'issues/README.md').write_text(REGISTRY.replace(ROW, ''))
        code, out, err = run(self.root, 'new', 'After the last fix')
        self.assertEqual(code, 0, out + err)
        registry = (self.root / 'issues/README.md').read_text()
        self.assertIn('|---|---|---|---|\n| [CG-2](CG-2.md) | P2 | Open | After the last fix |\n\nNext', registry)
        self.assertIn('Next available identifier: **CG-3**.', registry)
        code, out, err = run(self.root, 'check')
        self.assertEqual(code, 0, out + err)
        self.assertEqual(errors(out), [])

    def test_a_registry_without_a_table_is_refused_not_corrupted(self):
        registry = self.root / 'issues/README.md'
        text = 'Next available identifier: **CG-2**.\n'
        registry.write_text(text)
        code, out, err = run(self.root, 'new', 'Nowhere to go')
        self.assertNotEqual(code, 0, out)
        self.assertIn('table', err)
        self.assertEqual(registry.read_text(), text)
        self.assertFalse((self.root / 'issues/CG-2.md').exists())

    def test_next_honours_registry_counter_and_untracked_files(self):
        readme = self.root / 'issues/README.md'
        readme.write_text(readme.read_text().replace('**CG-2**', '**CG-4**'))
        self.assertEqual(run(self.root, 'next')[1].strip(), 'CG-4')
        (self.root / 'issues/CG-6.md').write_text('# CG-6: Someone else\n\n- Status: Open\n')
        self.assertEqual(run(self.root, 'next')[1].strip(), 'CG-7')

    def test_new_allocates_file_and_row(self):
        code, out, err = run(self.root, 'new', 'Guard test issue', '--priority', 'P3', '--area', 'Docs')
        self.assertEqual(code, 0, err)
        created = self.root / 'issues/CG-2.md'
        self.assertTrue(created.is_file())
        self.assertTrue(created.read_text().startswith('# CG-2: Guard test issue\n'))
        registry = (self.root / 'issues/README.md').read_text()
        self.assertIn('| [CG-2](CG-2.md) | P3 | Open | Guard test issue |', registry)
        self.assertIn('Next available identifier: **CG-3**.', registry)
        code, out, err = run(self.root, 'check')
        self.assertEqual(code, 0, err)
        self.assertEqual(errors(out), [])

    def test_new_never_overwrites(self):
        (self.root / 'issues/CG-2.md').write_text('# CG-2: Pre-existing\n\n- Status: Open\n')
        code, out, _ = run(self.root, 'new', 'Another')
        self.assertEqual(code, 0)
        self.assertTrue((self.root / 'issues/CG-3.md').is_file())
        self.assertEqual((self.root / 'issues/CG-2.md').read_text(),
                         '# CG-2: Pre-existing\n\n- Status: Open\n')

    def test_committed_retitle_and_deleted_identity_fail(self):
        issue = self.root / 'issues/CG-1.md'
        registry = self.root / 'issues/README.md'
        issue.write_text(issue.read_text().replace('Original defect', 'Reused identity'))
        registry.write_text(registry.read_text().replace('Original defect', 'Reused identity'))
        subprocess.run(['git', 'add', '-A'], cwd=self.root, check=True)
        subprocess.run(['git', 'commit', '-qm', 'reuse'], cwd=self.root, check=True)
        code, out, _ = run(self.root, 'check')
        self.assertEqual(code, 1)
        self.assertIn('title changed from the committed record', out)
        issue.unlink()
        registry.write_text(REGISTRY.replace(ROW, '').replace('**CG-2**', '**CG-1**'))
        subprocess.run(['git', 'add', '-A'], cwd=self.root, check=True)
        subprocess.run(['git', 'commit', '-qm', 'delete'], cwd=self.root, check=True)
        self.assertEqual(run(self.root, 'check')[0], 1)
        self.assertEqual(run(self.root, 'next')[1].strip(), 'CG-2')

    def test_bad_link_and_priority_fail(self):
        registry = self.root / 'issues/README.md'
        registry.write_text(REGISTRY.replace('(CG-1.md)', '(CG-2.md)'))
        self.assertEqual(run(self.root, 'check')[0], 1)
        registry.write_text(REGISTRY.replace('| P2 |', '| P3 |'))
        self.assertEqual(run(self.root, 'check')[0], 1)

    def test_invalid_input_leaves_registry_unchanged(self):
        for title in ('', 'a|b', 'a\nb'):
            self.assertNotEqual(run(self.root, 'new', title)[0], 0)
        self.assertEqual((self.root / 'issues/README.md').read_text(), REGISTRY)
        self.assertFalse((self.root / 'issues/CG-2.md').exists())

    def test_parallel_allocators_preserve_every_row(self):
        env = dict(os.environ, COGNIGRAPH_ROOT=str(self.root.parents[1]))
        jobs = [subprocess.Popen([sys.executable, str(SCRIPT), 'new', f'Parallel {i}'],
                                 cwd=self.root, env=env, stdout=subprocess.PIPE,
                                 stderr=subprocess.PIPE, text=True) for i in range(8)]
        for job in jobs:
            out, err = job.communicate(timeout=30)
            self.assertEqual(job.returncode, 0, out + err)
        code, out, err = run(self.root, 'check')
        self.assertEqual(code, 0, out + err)
        self.assertEqual(json.loads(out)['issues'], 9)

    def test_dated_records_may_sit_beside_the_tickets(self):
        issues = self.root / 'issues'
        for name in ('fixes-2026-09-08.md', 'notes.txt', 'batch-2026-12-04/README.md', 'CG-1.md.orig', 'cg-9.md'):
            (issues / name).parent.mkdir(exist_ok=True)
            (issues / name).write_text('dated record\n')
        code, out, err = run(self.root, 'check')
        self.assertEqual(code, 0, out + err)
        self.assertEqual(json.loads(out)['issues'], 1)

    def test_a_checkout_without_the_records_has_nothing_to_check_and_cannot_allocate(self):
        with tempfile.TemporaryDirectory() as folder:
            for layout in ('code/docs/private', 'empty/docs/private/issues'):
                public = Path(folder) / layout
                public.mkdir(parents=True)
                root = public if public.name == 'private' else public.parent
                code, out, err = run(root, 'check')
                self.assertEqual(code, 0, out + err)
                self.assertEqual(errors(out), [])
                self.assertIn('not checked out', json.loads(out)['skipped'])
                for command in (['next'], ['new', 'Found without records']):
                    code, out, err = run(root, *command)
                    self.assertNotEqual(code, 0, out)
                    self.assertIn('private records repository', err)
                self.assertEqual(list(root.rglob('CG-*.md')), [])

    def test_records_that_are_not_their_own_repository_fail_closed(self):
        # Copied into a public checkout without their history, Git would answer
        # for the enclosing repository, where the folder is ignored.
        with tempfile.TemporaryDirectory() as folder:
            checkout = Path(folder) / 'code'
            issues = checkout / 'docs/private/issues'
            issues.mkdir(parents=True)
            (issues / 'CG-1.md').write_text('# CG-1: Original defect\n\n- Status: Open\n- Priority: P2\n')
            (issues / 'README.md').write_text(REGISTRY)
            (checkout / '.gitignore').write_text('/docs/private/\n')
            subprocess.run(['git', 'init', '-q'], cwd=checkout, check=True, capture_output=True)
            for command in (['check'], ['next'], ['new', 'Found in a copy']):
                code, out, err = run(issues.parent, *command)
                self.assertNotEqual(code, 0, out)
                self.assertIn('not its own git repository', err)
            self.assertFalse((issues / 'CG-2.md').exists())

    def test_a_records_repository_without_a_commit_allocates_and_checks(self):
        with tempfile.TemporaryDirectory() as folder:
            records = Path(folder) / 'code/docs/private'
            (records / 'issues').mkdir(parents=True)
            (records / 'issues/README.md').write_text(REGISTRY.replace(
                '| [CG-1](CG-1.md) | P2 | Open | Original defect |\n', '').replace('CG-2', 'CG-1'))
            subprocess.run(['git', 'init', '-q'], cwd=records, check=True, capture_output=True)
            code, out, err = run(records, 'check')
            self.assertEqual(code, 0, out + err)
            # An empty table takes its first row under the header.
            for n, title in ((1, 'First finding'), (2, 'Second finding')):
                code, out, err = run(records, 'new', title)
                self.assertEqual(code, 0, out + err)
                self.assertIn(f'created docs/private/issues/CG-{n}.md', out)
            self.assertIn('|---|---|---|---|\n| [CG-1](CG-1.md) | P2 | Open | First finding |\n'
                          '| [CG-2](CG-2.md) | P2 | Open | Second finding |\n\nNext',
                          (records / 'issues/README.md').read_text())
            code, out, err = run(records, 'check')
            self.assertEqual(code, 0, out + err)
            self.assertEqual(json.loads(out)['issues'], 2)

    def test_shallow_history_fails_closed(self):
        with tempfile.TemporaryDirectory() as folder:
            clone = Path(folder) / 'clone/docs/private'
            subprocess.run(['git', 'clone', '-q', '--depth=1', self.root.as_uri(), str(clone)], check=True)
            self.assertNotEqual(run(clone, 'check')[0], 0)


if __name__ == '__main__':
    unittest.main()
