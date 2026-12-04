"""Exercise public documentation navigation using isolated Git working trees."""

import hashlib
import importlib.util
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

SCRIPT = Path(__file__).resolve().parents[1] / 'check-docs.py'
SPEC = importlib.util.spec_from_file_location('check_docs', SCRIPT)
docs = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(docs)


CHANGELOG = '# Changelog\n\n## v1.0.1 - 2026-01-03\n\n- Second.\n\n## v1.0.0 - 2026-01-02\n\n- First.\n'
RECORD = '# Record\n\n- Date: 2026-01-02\n- Status: v1.0.0\n- Kind: Change\n\n## What changed\n\nText.\n'


class DocumentationLinks(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = (Path(self.temp.name) / 'code').resolve()
        self.root.mkdir()
        subprocess.run(['git', 'init', '-q', str(self.root)], check=True)
        for attr, value in [('ROOT', self.root), ('PRODUCT', self.root.parent / 'docs')]:
            context = patch.object(docs, attr, value)
            context.start()
            self.addCleanup(context.stop)
        for name in ('README.md', 'AGENTS.md'):
            self.write(name, '# Test checkout\n')
        self.write('CHANGELOG.md', CHANGELOG)
        # As in the real repository: the private records checkout is ignored.
        self.write('.gitignore', '/docs/private/\n')

    def write(self, name, content):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content)
        return path

    def records(self):
        """A private records checkout with one change record and a current index."""
        self.write('docs/private/plans/documentation-migration-2026-09-10.json', '{}')
        self.write('docs/private/changelog/2026-01-02-record.md', RECORD)
        docs.check(write_index=True)

    def policy(self, entries):
        return self.write('docs/private/docs-links.json', json.dumps({
            'schema': 'cognigraph-docs-links-v1', 'frozen_link_exceptions': entries}))

    def freeze(self, name, content):
        path = self.write(name, content)
        self.policy({name: {'sha256': hashlib.sha256(path.read_bytes()).hexdigest(),
                            'reason': 'Preserved original; maintained navigation is separate.'}})
        return path

    def test_public_pages_check_all_target_types_and_anchors(self):
        self.write('docs/reference/guide.md', '# Guide\n\n## Existing\n')
        targets = ['../fixtures/m23/', '../.github/workflows/ci.yml',
                   '../../missing.md', '../../missing.json',
                   'guide.md#absent']
        self.write('docs/reference/new.md', '\n'.join(
            f'[Target {i}]({target})' for i, target in enumerate(targets)))
        report = docs.check()
        self.assertEqual(len(report['errors']), len(targets), report)
        for target in targets:
            self.assertTrue(any(target in error for error in report['errors']))

    def test_links_and_encoded_targets_pass(self):
        self.write('fixtures/m23/README.md', '# Templates\n')
        self.write('.github/workflows/ci.yml', 'name: CI\n')
        self.write('docs/reference/guide.md', '# Guide\n\n## Existing\n')
        self.write('docs/reference/with space.json', '{}')
        self.write('docs/architecture/deep/page.md',
                   '[Fixtures](../../../fixtures/m23/)\n'
                   '[Workflow](../../../.github/workflows/ci.yml)\n'
                   '[Guide](../../reference/guide.md#existing)\n'
                   '[JSON](../../reference/with%20space.json)\n')
        report = docs.check()
        self.assertEqual(report['errors'], [])
        self.assertEqual((report['private_documents'], report['private_records_checked']), (0, False))

    def test_source_examples_are_not_treated_as_navigation(self):
        self.write('docs/reference/examples.md',
                   '```md\n[Example](missing.md)\n```\n'
                   '`[Inline example](missing.json)`\n')
        self.assertEqual(docs.check()['errors'], [])

    def test_optional_product_checkout_still_requires_explicit_validation(self):
        self.write('docs/overview.md', '[Product](../../docs/README.md)\n')
        self.assertEqual(docs.check()['errors'], [])
        self.assertTrue(docs.check(include_product=True)['errors'])
        product = self.root.parent / 'docs'
        product.mkdir()
        (product / 'README.md').write_text('# Product\n')
        self.assertEqual(docs.check(include_product=True)['errors'], [])

    def test_public_changelog_needs_ordered_dated_version_sections(self):
        cases = [
            ('# Changelog\n\nNo release yet.\n', 'no version section'),
            ('# Releases\n\n## v1.0.0 - 2026-01-02\n\n- First.\n', 'first line'),
            ('# Changelog\n\n## 1.0.0 - 2026-01-02\n\n- First.\n\n## v0.9.0 - 2026-01-01\n\n- Earlier.\n', 'section heading'),
            ('# Changelog\n\n## v1.0.0 — 2026-01-02\n\n- First.\n\n## v0.9.0 - 2026-01-01\n\n- Earlier.\n', 'section heading'),
            ('# Changelog\n\n## v1.0 - 2026-01-02\n\n- First.\n\n## v0.9.0 - 2026-01-01\n\n- Earlier.\n', 'section heading'),
            ('# Changelog\n\n## v1.0.0 - 2026-01-02\n\n- First.\n\n## v1.0.1 - 2026-01-03\n\n- Second.\n',
             'out of order'),
            ('# Changelog\n\n## v1.0.0 - 2026-01-02\n\n- First.\n\n## v1.0.0 - 2026-01-02\n\n- Again.\n',
             'out of order'),
            # Numeric order, not text order: 1.0.10 is newer than 1.0.9.
            ('# Changelog\n\n## v1.0.9 - 2026-01-02\n\n- Ninth.\n\n## v1.0.10 - 2026-01-03\n\n- Tenth.\n',
             'out of order'),
            ('# Changelog\n\n## v1.0.0 - 2026-02-30\n\n- First.\n', 'invalid date'),
            ('# Changelog\n\n## v1.0.0 - 2026-01-02\n\nProse only.\n', 'no entry line'),
            ('# Changelog\n\n## v1.0.1 - 2026-01-03\n\n## v1.0.0 - 2026-01-02\n\n- First.\n', 'no entry line'),
        ]
        for text, message in cases:
            with self.subTest(message=message, text=text):
                self.write('CHANGELOG.md', text)
                errors = docs.check()['errors']
                self.assertEqual(len(errors), 1, errors)
                self.assertIn(message, errors[0])
        self.write('CHANGELOG.md', '# Changelog\n\n## v1.0.10 - 2026-01-03\n\n- Tenth.\n\n'
                   '```\n## not a heading\n```\n\n## v1.0.9 - 2026-01-02\n\n- Ninth.\n')
        self.assertEqual(docs.check()['errors'], [])
        (self.root / 'CHANGELOG.md').unlink()
        self.assertTrue(any('CHANGELOG.md is missing' in e for e in docs.check()['errors']))

    def test_a_public_document_may_not_link_a_private_record_present_or_not(self):
        self.write('docs/reference/guide.md', '[Ticket](../private/issues/CG-1.md)\n'
                   '[Folder](../private/)\n[Decision](../private/decisions/decision_x.md#why)\n')
        errors = docs.check()['errors']
        self.assertEqual(len(errors), 3, errors)
        self.assertTrue(all('links the private record' in e for e in errors))
        self.records()
        self.write('docs/private/issues/CG-1.md', '# CG-1: Ticket\n')
        self.write('docs/private/decisions/decision_x.md', '# Decision\n\n## Why\n')
        errors = docs.check()['errors']
        self.assertEqual(len(errors), 3, errors)
        self.assertTrue(all('links the private record' in e for e in errors))
        # A look-alike sibling is ordinary public navigation.
        self.write('docs/reference/guide.md', '[Sibling](../private-notes.md)\n')
        self.write('docs/private-notes.md', '# Notes\n')
        self.assertEqual(docs.check()['errors'], [])

    def test_private_records_are_checked_when_the_checkout_is_present(self):
        self.records()
        self.write('docs/reference/guide.md', '# Guide\n\n## Existing\n')
        self.write('docs/private/issues/CG-1.md', '# CG-1: Ticket\n\n[Batch](fixes-2026-09-08.md#evidence)\n'
                   '[Guide](../../reference/guide.md#existing) [Record](../changelog/2026-01-02-record.md)\n')
        self.write('docs/private/issues/fixes-2026-09-08.md', '# Fixes\n\n## Evidence\n')
        # The records repository's own Git data is not documentation.
        self.write('docs/private/.git/description.md', '[Broken](missing.md)\n')
        report = docs.check()
        self.assertEqual(report['errors'], [], report)
        self.assertEqual((report['private_documents'], report['private_records_checked']), (4, True))

        self.write('docs/private/issues/CG-1.md', '# CG-1: Ticket\n\n[Absent](fixes-2026-09-08.md#absent)\n'
                   '[Unknown](review-2026-11-11.md) [Old layout](../reference/guide.md)\n')
        errors = docs.check()['errors']
        self.assertEqual(len(errors), 3, errors)
        self.assertTrue(any('missing anchor' in error for error in errors))
        self.assertTrue(any('missing review-2026-11-11.md' in error for error in errors))
        self.assertTrue(any('missing ../reference/guide.md' in error for error in errors))

    def test_change_records_and_their_index_are_checked_only_with_the_private_checkout(self):
        self.assertTrue(any('needs the private records checkout' in e
                            for e in docs.check(write_index=True)['errors']))
        self.assertFalse((self.root / 'docs/private').exists())
        self.records()
        self.assertEqual(docs.check()['changelog_records'], 1)
        self.write('docs/private/changelog/2026-01-03-second.md', RECORD.replace('2026-01-02', '2026-01-03'))
        self.assertTrue(any('index is stale' in e for e in docs.check()['errors']))
        self.assertEqual(docs.check(write_index=True)['errors'], [])
        for change, message in [(('- Status: v1.0.0', '- Status: Shipped'), 'invalid Status'),
                                (('- Date: 2026-01-03', '- Date: 2026-01-04'), 'filename does not match Date'),
                                (('- Kind: Change\n', ''), 'missing title, Date, Status or Kind'),
                                (('## What changed', 'What changed'), 'missing record body')]:
            with self.subTest(message=message):
                self.write('docs/private/changelog/2026-01-03-second.md',
                           RECORD.replace('2026-01-02', '2026-01-03').replace(*change))
                self.assertTrue(any(message in e for e in docs.check()['errors']))

    def test_exact_original_is_skipped_only_while_hash_matches(self):
        self.records()
        path = self.freeze('docs/private/plans/archive/source.original.md', '[Old](missing.md)\n')
        report = docs.check()
        self.assertEqual(report['errors'], [])
        self.assertEqual(report['frozen_documents_skipped'], 1)
        path.write_text('[Edited](different.md)\n')
        report = docs.check()
        self.assertEqual(report['frozen_documents_skipped'], 0)
        self.assertTrue(any('frozen original changed' in e for e in report['errors']))
        self.assertTrue(any('missing different.md' in e for e in report['errors']))

    def test_original_filename_or_a_missing_policy_does_not_exempt_a_document(self):
        self.records()
        self.write('docs/private/plans/archive/unreviewed.original.md', '[Broken](missing.json)\n')
        self.assertTrue(any('missing missing.json' in e for e in docs.check()['errors']))
        self.policy({})
        self.assertTrue(any('missing missing.json' in e for e in docs.check()['errors']))

    def test_missing_frozen_original_fails(self):
        self.records()
        path = self.freeze('docs/private/plans/archive/source.original.md', '# Original\n')
        path.unlink()
        self.assertTrue(any('missing or unsafe frozen original' in e for e in docs.check()['errors']))

    def test_invalid_exception_paths_hashes_reasons_and_schemas_fail(self):
        self.records()
        self.write('docs/reference/source.md', '# Public page\n')
        self.write('docs/private/source.md', '# Record\n')
        for entries in [
            {'docs/private/../reference/source.md': {'sha256': 'a' * 64, 'reason': 'invalid traversal'}},
            # A public page cannot be frozen: only private originals can.
            {'docs/reference/source.md': {'sha256': 'a' * 64, 'reason': 'public page'}},
            {'docs/private/source.md': {'sha256': 'invalid', 'reason': 'invalid hash'}},
            {'docs/private/source.md': {'sha256': 'a' * 64, 'reason': ''}},
            {'docs/private/source.txt': {'sha256': 'a' * 64, 'reason': 'not Markdown'}},
        ]:
            with self.subTest(entries=entries):
                self.policy(entries)
                self.assertTrue(docs.check()['errors'])
        self.write('docs/private/docs-links.json', '{"schema":"unknown"}')
        self.assertTrue(any('policy could not be checked' in e for e in docs.check()['errors']))
        self.write('docs/private/docs-links.json', 'not json')
        self.assertTrue(any('policy could not be checked' in e for e in docs.check()['errors']))


if __name__ == '__main__':
    unittest.main()
