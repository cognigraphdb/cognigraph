#!/usr/bin/env python3
"""Scan both built editions; fail on any vulnerability with an available fix,
and on an image that ships a library its static binaries cannot load."""
from collections import Counter
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from docker_images import IMAGES, ROOT, output, require

# Both binaries are static (CG-282), so nothing in the image can load these.
# An image that ships one anyway is blocked by that library's next advisory
# until its base is rebuilt, which is how CG-281 stopped every candidate.
# Each entry: what it is, its Debian or Alpine source package, its binary names.
REFUSED_PACKAGES = (
    ('C library', r'glibc|musl', r'glibc|libc6.*|libc-bin|musl|musl-.*'),
    ('compiler runtime', r'gcc(-[0-9]+)?', r'libgcc.*|gcc-[0-9]+-base|libstdc\+\+[0-9]*|libgomp[0-9]*'),
    ('OpenSSL', r'openssl', r'openssl|libssl[0-9].*'),
)


def findings(report, image_id):
    require(report.get('SchemaVersion') == 2, 'Unsupported Trivy report schema')
    metadata = report.get('Metadata', {})
    require(metadata.get('ImageID') == image_id, 'Scan does not match the built image')
    require(metadata.get('OS', {}).get('Family') == 'debian', 'Missing Debian scan coverage')
    require(not metadata['OS'].get('EOSL', False), 'Container OS is end of life')
    results = report.get('Results', [])
    require(any(r.get('Class') == 'os-pkgs' and r.get('Packages') for r in results),
            'Missing operating-system package inventory')
    packages = [package for result in results for package in result.get('Packages') or []]
    carried = []
    for kind, sources, names in REFUSED_PACKAGES:
        found = sorted({package.get('Name', '?') for package in packages
                        if re.fullmatch(sources, package.get('SrcName', ''))
                        or re.fullmatch(names, package.get('Name', ''))})
        if found:
            carried.append(f"{kind} {', '.join(found)}")
    require(not carried, 'The runtime image carries packages its static binaries cannot load: '
            + '; '.join(carried))
    vulnerabilities = []
    for result in results:
        for item in result.get('Vulnerabilities', []):
            require(all(item.get(key) for key in ('VulnerabilityID', 'PkgName',
                                                 'InstalledVersion', 'Severity')),
                    'Incomplete vulnerability record')
            vulnerabilities.append(item)
    return vulnerabilities


def scan(edition, image_id, directory):
    report_path = directory / f'{edition}.json'
    # Local ignore files, configuration and TRIVY_* overrides must not weaken CI.
    environment = {key: value for key, value in os.environ.items()
                   if not key.startswith('TRIVY_')}
    subprocess.run([
        'trivy', 'image', '--scanners', 'vuln', '--image-src', 'docker',
        '--config', str(directory / 'empty.yaml'),
        '--ignorefile', str(directory / 'empty.ignore'),
        '--format', 'json', '--output', str(report_path), '--list-all-pkgs',
        '--timeout', '10m', image_id,
    ], cwd=directory, env=environment, check=True)
    items = findings(json.loads(report_path.read_text()), image_id)
    fixed = [item for item in items if item.get('FixedVersion', '').strip()]
    summary = dict(Counter(item['Severity'] for item in items))
    print(f'{edition}: {len(items)} package/CVE findings {summary}; '
          f'{len(fixed)} have fixes; full report: {report_path}', flush=True)
    for item in fixed:
        print(f"BLOCK {edition}: {item['VulnerabilityID']} {item['PkgName']} "
              f"{item['InstalledVersion']} -> {item['FixedVersion']} ({item['Severity']})",
              flush=True)
    return {'image_id': image_id, 'findings': len(items), 'by_severity': summary,
            'fixable': len(fixed), 'report': report_path.name}


def main():
    parent = ROOT / 'target/ci/image-security'
    parent.mkdir(parents=True, exist_ok=True)
    directory = Path(tempfile.mkdtemp(prefix='run-', dir=parent))
    (directory / 'empty.yaml').write_text('{}\n')
    (directory / 'empty.ignore').write_text('')
    # Pin IDs before either scan, so mutable local tags cannot change its subject.
    images = {edition: output('docker', 'image', 'inspect', '--format', '{{.Id}}', image)
              for edition, (image, _) in IMAGES.items()}
    summaries, errors = {}, []
    for edition, image_id in images.items():
        try:
            summaries[edition] = scan(edition, image_id, directory)
        except (OSError, ValueError, RuntimeError, subprocess.CalledProcessError) as error:
            errors.append(f'{edition}: {error}')
    (directory / 'summary.json').write_text(json.dumps(
        {'editions': summaries, 'errors': errors}, indent=2) + '\n')
    (directory / 'scanner.json').write_text(output('trivy', '--version', '--format', 'json'))
    require(not errors, 'Image scan failed: ' + '; '.join(errors))
    require(not any(result['fixable'] for result in summaries.values()),
            'Fixable image vulnerabilities block this candidate')
    print('PASS: no fixable image vulnerabilities. Unfixed findings remain in the reports; '
          'this is not a zero-CVE or exploitability claim.', flush=True)


if __name__ == '__main__':
    try:
        main()
    except (OSError, ValueError, RuntimeError, subprocess.CalledProcessError) as error:
        print(error, file=sys.stderr)
        raise SystemExit(1)
