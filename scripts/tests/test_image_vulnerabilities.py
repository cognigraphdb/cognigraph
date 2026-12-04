"""Image scan regressions: coverage, exact subject, failures and suppression bypasses."""
import copy
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / 'scripts'))
spec = importlib.util.spec_from_file_location('image_vulnerabilities',
                                             ROOT / 'scripts/check-image-vulnerabilities.py')
scanner = importlib.util.module_from_spec(spec)
spec.loader.exec_module(scanner)
IMAGE = 'sha256:' + 'a' * 64
REPORT = {'SchemaVersion': 2, 'Metadata': {'ImageID': IMAGE, 'OS': {'Family': 'debian'}},
          'Results': [{'Class': 'os-pkgs', 'Packages': [{'Name': 'base-files'}],
                       'Vulnerabilities': []}]}


def vulnerability(severity='LOW', fixed='2'):
    return {'VulnerabilityID': 'CVE-2099-0001', 'PkgName': 'synthetic',
            'InstalledVersion': '1', 'FixedVersion': fixed, 'Severity': severity}


class ScanCoverage(unittest.TestCase):
    def test_empty_inventory_wrong_identity_or_unsupported_os_is_not_a_clean_scan(self):
        variants = []
        for key, value in [('SchemaVersion', 1), ('Results', [])]:
            report = copy.deepcopy(REPORT)
            report[key] = value
            variants.append(report)
        for os_info in ({}, {'Family': 'debian', 'EOSL': True}, {'Family': 'unknown'}):
            report = copy.deepcopy(REPORT)
            report['Metadata']['OS'] = os_info
            variants.append(report)
        report = copy.deepcopy(REPORT)
        report['Metadata']['ImageID'] = 'sha256:' + 'b' * 64
        variants.append(report)
        for report in variants:
            with self.subTest(report=report), self.assertRaises(RuntimeError):
                scanner.findings(report, IMAGE)
        self.assertEqual(scanner.findings(REPORT, IMAGE), [])

    def test_incomplete_finding_cannot_silently_qualify(self):
        report = copy.deepcopy(REPORT)
        report['Results'][0]['Vulnerabilities'] = [{'PkgName': 'synthetic'}]
        with self.assertRaisesRegex(RuntimeError, 'Incomplete'):
            scanner.findings(report, IMAGE)

    def test_all_fixable_severities_block_and_unfixed_findings_are_retained(self):
        report = copy.deepcopy(REPORT)
        items = [vulnerability(severity) for severity in ('LOW', 'MEDIUM', 'HIGH', 'CRITICAL')]
        items.append(vulnerability('HIGH', ''))
        report['Results'][0]['Vulnerabilities'] = items
        with tempfile.TemporaryDirectory() as folder:
            directory = Path(folder)
            def fake_run(command, **kwargs):
                self.assertEqual(command[-1], IMAGE)
                self.assertEqual(kwargs['cwd'], directory)
                self.assertFalse(any(k.startswith('TRIVY_') for k in kwargs['env']))
                self.assertIn(str(directory / 'empty.ignore'), command)
                self.assertIn(str(directory / 'empty.yaml'), command)
                self.assertTrue(kwargs['check'])
                (directory / 'community.json').write_text(json.dumps(report))
            with patch.dict(os.environ, {'TRIVY_IGNORE_UNFIXED': 'true', 'TRIVY_SEVERITY': 'LOW'}), \
                    patch.object(scanner.subprocess, 'run', side_effect=fake_run):
                result = scanner.scan('community', IMAGE, directory)
            self.assertEqual(result['fixable'], 4)
            self.assertEqual(result['findings'], 5)
            self.assertEqual(result['by_severity']['HIGH'], 2)

    def test_failure_in_either_edition_blocks_even_if_the_other_is_clean(self):
        for failure in (RuntimeError('invalid report'),
                        subprocess.CalledProcessError(1, ['trivy'])):
            with tempfile.TemporaryDirectory() as folder, \
                    patch.object(scanner, 'ROOT', Path(folder)), \
                    patch.object(scanner, 'output', return_value=IMAGE), \
                    patch.object(scanner, 'scan', side_effect=[failure, {'fixable': 0}]) as scan:
                with self.assertRaisesRegex(RuntimeError, 'Image scan failed'):
                    scanner.main()
                self.assertEqual(scan.call_count, 2)

    def test_fixable_finding_fails_the_complete_gate(self):
        with tempfile.TemporaryDirectory() as folder, \
                patch.object(scanner, 'ROOT', Path(folder)), \
                patch.object(scanner, 'output', return_value=IMAGE), \
                patch.object(scanner, 'scan', side_effect=[{'fixable': 0}, {'fixable': 1}]):
            with self.assertRaisesRegex(RuntimeError, 'Fixable image vulnerabilities'):
                scanner.main()


class RuntimeInventory(unittest.TestCase):
    """The binaries are static, so the image must ship no C library, compiler
    runtime or OpenSSL package (CG-281, CG-282)."""

    @staticmethod
    def report(*packages):
        report = copy.deepcopy(REPORT)
        report['Results'][0]['Packages'] = [
            {'Name': 'base-files', 'SrcName': 'base-files'}, *packages]
        return report

    def test_an_image_that_carries_a_c_library_does_not_qualify(self):
        for package in ({'Name': 'libc6', 'SrcName': 'glibc'},
                        {'Name': 'libc-bin', 'SrcName': 'glibc'},
                        {'Name': 'musl', 'SrcName': 'musl'},
                        {'Name': 'musl-utils', 'SrcName': 'musl'},
                        {'Name': 'renamed-by-a-transition', 'SrcName': 'glibc'},
                        # An inventory without source names is judged by the binary name.
                        {'Name': 'libc6'}, {'Name': 'libc6-amd64-cross'}, {'Name': 'libc-bin'},
                        {'Name': 'musl'}, {'Name': 'glibc'}):
            with self.subTest(package=package), self.assertRaisesRegex(RuntimeError, 'C library'):
                scanner.findings(self.report(package), IMAGE)

    def test_an_image_that_carries_the_compiler_runtime_does_not_qualify(self):
        for package in ({'Name': 'libgcc-s1', 'SrcName': 'gcc-14'},
                        {'Name': 'gcc-14-base', 'SrcName': 'gcc-14'},
                        {'Name': 'libstdc++6', 'SrcName': 'gcc-15'},
                        {'Name': 'libgomp1', 'SrcName': 'gcc-14'},
                        {'Name': 'libgcc-s1'}, {'Name': 'gcc-14-base'}, {'Name': 'libstdc++6'},
                        {'Name': 'libgcc'}):
            with self.subTest(package=package), \
                    self.assertRaisesRegex(RuntimeError, 'compiler runtime'):
                scanner.findings(self.report(package), IMAGE)

    def test_every_refused_package_is_named_once_in_order(self):
        report = self.report({'Name': 'libssl3t64', 'SrcName': 'openssl'},
                             {'Name': 'libc6', 'SrcName': 'glibc'},
                             {'Name': 'libgcc-s1', 'SrcName': 'gcc-14'})
        report['Results'].append({'Class': 'os-pkgs',
                                  'Packages': [{'Name': 'libc6', 'SrcName': 'glibc'}]})
        with self.assertRaises(RuntimeError) as refusal:
            scanner.findings(report, IMAGE)
        message = str(refusal.exception)
        self.assertEqual(message.count('libc6'), 1)
        for name in ('libc6', 'libgcc-s1', 'libssl3t64'):
            self.assertIn(name, message)

    def test_the_static_base_inventory_passes(self):
        report = self.report(*({'Name': name, 'SrcName': name} for name in (
            'ca-certificates', 'media-types', 'netbase', 'tzdata')),
            {'Name': 'tzdata-legacy', 'SrcName': 'tzdata'})
        self.assertEqual(scanner.findings(report, IMAGE), [])

    def test_an_image_that_carries_openssl_does_not_qualify(self):
        for package in ({'Name': 'libssl3t64', 'SrcName': 'openssl'},
                        {'Name': 'openssl', 'SrcName': 'openssl'},
                        {'Name': 'openssl-provider-legacy', 'SrcName': 'openssl'},
                        {'Name': 'renamed-by-a-transition', 'SrcName': 'openssl'},
                        # An inventory without source names is judged by the binary name.
                        {'Name': 'libssl3t64'}, {'Name': 'libssl1.1'}, {'Name': 'openssl'}):
            with self.subTest(package=package), self.assertRaisesRegex(RuntimeError, 'OpenSSL'):
                scanner.findings(self.report(package), IMAGE)

    def test_openssl_in_a_second_result_is_found(self):
        report = self.report()
        report['Results'].append({'Class': 'os-pkgs',
                                  'Packages': [{'Name': 'libssl3t64', 'SrcName': 'openssl'}]})
        with self.assertRaisesRegex(RuntimeError, 'OpenSSL'):
            scanner.findings(report, IMAGE)

    def test_packages_that_only_resemble_a_refused_one_pass(self):
        report = self.report({'Name': 'ca-certificates', 'SrcName': 'ca-certificates'},
                             {'Name': 'libcap2', 'SrcName': 'libcap2'},
                             {'Name': 'libc', 'SrcName': 'unrelated'},
                             {'Name': 'gcc-cross-notes', 'SrcName': 'unrelated'},
                             {'Name': 'musllike', 'SrcName': 'unrelated'},
                             {'Name': 'libssh2-1', 'SrcName': 'libssh2'},
                             {'Name': 'libssl-doc-reader', 'SrcName': 'unrelated'},
                             {'Name': 'opensslish', 'SrcName': 'unrelated'})
        self.assertEqual(scanner.findings(report, IMAGE), [])


if __name__ == '__main__':
    unittest.main()
