"""Publication boundaries must fail closed without requiring a private checkout."""

import hashlib
import importlib.util
import json
from pathlib import Path
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / 'check-public-distribution.py'
SPEC = importlib.util.spec_from_file_location('public_distribution', SCRIPT)
policy_check = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(policy_check)


class PublicDistributionTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name) / 'code'
        self.private = Path(self.temp.name) / 'private'
        self.original = 'fixtures/semantic-neurons/trial/provider-calls.json'
        self.body = b'preserved capture'
        self.entry = {
            'id': hashlib.sha256(self.original.encode()).hexdigest()[:20],
            'original_path': self.original, 'package': 'trial', 'access': 'private',
            'archive_path': 'archives/2026-09-13-public-boundary/original/' + self.original,
            'sha256': hashlib.sha256(self.body).hexdigest(), 'bytes': len(self.body),
        }
        self.write(policy_check.POLICY, {
            'max_file_bytes': 4096, 'size_exceptions': {},
            'private_capture_prefixes': ['ui/audit/'],
            'private_capture_filenames': ['provider-calls.json'],
            'public_documentation': ['docs/README.md', 'docs/reference/', 'docs/architecture/',
                                     'docs/research/benchmarks/'],
            'internal_records': ['docs/architecture/design-notes/', 'ui/TODO.md'],
            'internal_reference_exempt': ['scripts/issue.py', 'scripts/tests/'],
            'semantic_neuron_test_inputs': {},
        })
        self.catalog = {'schema': 'cognigraph-private-evidence-catalog-v1',
                        'repository': 'cognigraphdb/cognigraph-evidence',
                        'artifacts': [self.entry]}
        self.write(policy_check.CATALOG, self.catalog)
        e = self.entry
        self.write('docs/private/evidence/trial.md', f"# Trial\n\n## Artifact {e['id']}\n\n"
                   f"`{self.original}`\n\n- SHA-256: `{e['sha256']}`\n- Bytes: {e['bytes']}\n")
        p = self.private / self.entry['archive_path']
        p.parent.mkdir(parents=True)
        p.write_bytes(self.body)

    def write(self, name, value):
        p = self.root / name
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(json.dumps(value) if isinstance(value, dict) else value)

    def check(self, private=False):
        # As Git lists them: the private records checkout is ignored by the public repository.
        names = [name for name in (p.relative_to(self.root).as_posix() for p in self.root.rglob('*') if p.is_file())
                 if not name.startswith('docs/private/')]
        return policy_check.check(self.root, names, self.private if private else None)

    def test_public_checkout_works_without_private_access(self):
        (self.private / self.entry['archive_path']).unlink()
        self.assertEqual(self.check()['errors'], [])
        self.assertTrue(self.check(private=True)['errors'])

    def test_private_byte_tampering_is_detected(self):
        self.assertEqual(self.check(private=True)['private_originals_verified'], 1)
        (self.private / self.entry['archive_path']).write_bytes(b'altered capture!')
        self.assertTrue(self.check(private=True)['errors'])

    def test_raw_captures_cannot_return_under_old_or_new_locations(self):
        for name in ['ui/audit/new/check.json', 'docs/issues/evidence/result.json',
                     'docs/research/benchmarks/provider-calls.json', 'ui/screenshot.png']:
            with self.subTest(name=name):
                self.write(name, 'small synthetic placeholder')
                self.assertTrue(self.check()['errors'])
                (self.root / name).unlink()

    def test_unreviewed_test_corpus_and_oversized_files_are_rejected(self):
        self.write('fixtures/semantic-neurons/new/labels.json', '{}')
        self.assertTrue(self.check()['errors'])
        (self.root / 'fixtures/semantic-neurons/new/labels.json').unlink()
        self.write('docs/reference/results.bin', 'x' * 4096)
        self.assertEqual(self.check()['errors'], [])
        self.write('docs/reference/results.bin', 'x' * 4097)
        self.assertTrue(self.check()['errors'])

    def test_compiler_cache_cannot_be_required_as_public_fixture(self):
        name = 'fixtures/semantic-neurons/trial/__pycache__/score.pyc'
        policy = json.loads((self.root / policy_check.POLICY).read_text())
        policy['semantic_neuron_test_inputs'][name] = {'sha256': hashlib.sha256(b'cache').hexdigest()}
        self.write(policy_check.POLICY, policy)
        self.write(name, 'cache')
        self.assertIn('Public test input policy contains an invalid fixture path', self.check()['errors'])

    def test_real_origin_and_credential_shape_are_rejected_without_echo(self):
        for value in ['https://example-test.' + 'up.railway.app', 'ghp_' + 'A' * 36]:
            self.write('docs/reference/example.md', value)
            errors = self.check()['errors']
            self.assertTrue(errors)
            self.assertNotIn(value, str(errors))

    def test_catalog_paths_duplicates_and_descriptors_are_checked(self):
        self.entry['archive_path'] = '../outside'
        self.write(policy_check.CATALOG, self.catalog)
        self.assertTrue(self.check()['errors'])
        self.entry['archive_path'] = 'archives/2026-09-13-public-boundary/original/' + self.original
        self.catalog['artifacts'].append(dict(self.entry))
        self.write(policy_check.CATALOG, self.catalog)
        self.assertTrue(self.check()['errors'])
        self.catalog['artifacts'].pop()
        self.write(policy_check.CATALOG, self.catalog)
        self.write('docs/private/evidence/trial.md', '# Unsupported success claim\n')
        self.assertTrue(self.check()['errors'])

    def test_docs_holds_only_the_listed_developer_documentation(self):
        allowed = ['docs/README.md', 'docs/reference/cgql.md', 'docs/reference/deep/er/page.md',
                   'docs/research/benchmarks/run.md', 'documentation/notes.md', 'crates/docs/decisions/x.md']
        for name in allowed:
            self.write(name, 'page')
        self.assertEqual(self.check()['errors'], [])
        # Internal records under their old public names, look-alike prefixes, and a
        # private record that was force-added to the public index.
        refused = ['docs/issues/CG-1.md', 'docs/decisions/decision_x.md', 'docs/changelog/2026-01-02-x.md',
                   'docs/plans/roadmap.md', 'docs/evidence/catalog.json', 'docs/implementation-plan.md',
                   'docs/research/experiments/run.md', 'docs/research/benchmarks.md', 'docs/README.md.bak',
                   'docs/reference.md', 'docs/referenceX/page.md', 'docs/notes.md']
        for name in refused:
            self.write(name, 'record')
        errors = self.check()['errors']
        self.assertEqual(len(errors), len(refused), errors)
        for name in refused:
            self.assertTrue(any(error.startswith(name + ': docs/ holds developer documentation only')
                                for error in errors), name)
        names = [p.relative_to(self.root).as_posix() for p in self.root.rglob('*') if p.is_file()]
        forced = policy_check.check(self.root, names)['errors']
        self.assertTrue(any(error.startswith('docs/private/evidence/trial.md: docs/ holds') for error in forced))

    def test_internal_records_are_refused_inside_allowed_folders_and_outside_docs(self):
        # Neighbours and look-alikes of the listed records stay public.
        for name in ['docs/architecture/components.md', 'docs/architecture/design-notes.md',
                     'docs/architecture/design-notesX/page.md', 'ui/TODO.md.tsx', 'ui/src/TODO.md',
                     'crates/ui/TODO.md', 'TODO.md']:
            self.write(name, 'page')
        self.assertEqual(self.check()['errors'], [])
        refused = ['docs/architecture/design-notes/README.md', 'docs/architecture/design-notes/deep/er/note.md',
                   'ui/TODO.md']
        for name in refused:
            self.write(name, 'record')
        errors = self.check()['errors']
        self.assertEqual(len(errors), len(refused), errors)
        for name in refused:
            self.assertIn(f'{name}: internal record; it belongs in the private records repository', errors)

    def test_source_and_documentation_do_not_name_tickets_or_decision_records(self):
        # Shapes that only look like a reference, and the files that own the identifier format.
        allowed = {
            'crates/a/src/lib.rs': '// CG-N tickets are private; see ACG-1x, CG- 12, cg-12 and CG-x9.\n'
                                   'let expected_promotion_head_decision_id = decision_2;\n',
            'docs/reference/page.md': 'The decision_index.md.bak and decision_.md names are not records.\n',
            'scripts/issue.py': "ID = 'CG-12'\n",
            'scripts/tests/test_issue_registry.py': "self.assertIn('CG-7', rows)  # decision_x.md\n",
        }
        for name, text in allowed.items():
            self.write(name, text)
        self.assertEqual(self.check()['errors'], [])
        refused = {
            'crates/a/src/gate.rs': '//! CG-104: the sandbox.\n',
            'crates/a/tests/t.rs': 'let reason = "kept by (CG-9)";\n',
            'docs/reference/guide.md': 'See decision_cgql_v2.md.\n',
            'deploy/values.yaml': '# fixed in CG-2817\n',
            'scripts/issue.py.bak': 'CG-1\n',
            'scripts/testsX/t.py': '# decision_a1_b.md\n',
        }
        for name, text in refused.items():
            self.write(name, text)
        errors = self.check()['errors']
        self.assertEqual(len(errors), len(refused), errors)
        for name in refused:
            self.assertIn(f'{name}: names an internal ticket or decision record', errors)
        # The finding does not echo the identifier.
        self.assertFalse(any('CG-104' in error or 'decision_cgql' in error for error in errors))

    def test_a_policy_without_an_internal_list_is_not_read_as_an_empty_one(self):
        policy = json.loads((self.root / policy_check.POLICY).read_text())
        for key in ('internal_records', 'internal_reference_exempt'):
            broken = {name: value for name, value in policy.items() if name != key}
            self.write(policy_check.POLICY, broken)
            with self.assertRaises(KeyError):
                self.check()

    def test_a_checkout_without_the_private_records_skips_the_catalog_and_still_guards_the_tree(self):
        import shutil
        shutil.rmtree(self.root / 'docs/private')
        report = self.check()
        self.assertEqual(report['errors'], [])
        self.assertFalse(report['evidence_catalog_checked'])
        self.write('docs/decisions/decision_x.md', 'record')
        self.assertEqual(len(self.check()['errors']), 1)
        (self.root / 'docs/decisions/decision_x.md').unlink()
        # Verifying archived originals without the catalog that names them cannot pass.
        self.assertTrue(self.check(private=True)['errors'])


if __name__ == '__main__':
    unittest.main()
