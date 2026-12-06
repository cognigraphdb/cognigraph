#!/usr/bin/env python3
"""Qualify Native release binaries with owned stores and a local embedding stub.

Reuses the Native runtime protocol, adding current startup rejection probes.
The output must be a new path. No existing data or environment file is changed.
"""
import argparse
import hashlib
import importlib.util
import json
from pathlib import Path
import subprocess
import tempfile
import threading
from http.server import ThreadingHTTPServer

ROOT = Path(__file__).resolve().parents[1]
PROTOCOL = ROOT / 'docs/verification/harnesses/native-runtime-http.py'
spec = importlib.util.spec_from_file_location('native_protocol', PROTOCOL)
protocol = importlib.util.module_from_spec(spec)
spec.loader.exec_module(protocol)


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def rejected_configuration(binary, edition, root):
    cases = [
        ('bootstrap-without-auth', {'COGNIGRAPH_ADMIN_PASSWORD': 'synthetic'}, 'COGNIGRAPH_AUTH_ENABLED=true'),
        ('bootstrap-without-jwt', {'COGNIGRAPH_AUTH_ENABLED': 'true', 'COGNIGRAPH_ADMIN_PASSWORD': 'synthetic'}, 'COGNIGRAPH_JWT_SECRET'),
        ('invalid-listen-address', {'COGNIGRAPH_PORT': 'invalid'}, 'COGNIGRAPH_PORT must be a whole number'),
        # Each of these used to start, with the control switched off.
        ('auth-wrong-case', {'COGNIGRAPH_AUTH_ENABLED': 'True'}, 'COGNIGRAPH_AUTH_ENABLED must be true or false, got "True"'),
        ('auth-empty', {'COGNIGRAPH_AUTH_ENABLED': ''}, 'COGNIGRAPH_AUTH_ENABLED is set but empty'),
        ('token-lifetime-unit', {'COGNIGRAPH_TOKEN_TTL_SECS': '90d'}, 'COGNIGRAPH_TOKEN_TTL_SECS must be a whole number'),
        ('rate-limit-unit', {'COGNIGRAPH_RATE_LIMIT_PER_MINUTE': '100/min'}, 'COGNIGRAPH_RATE_LIMIT_PER_MINUTE must be a whole number'),
        ('row-cap-exponent', {'COGNIGRAPH_CGQL_MAX_SOURCE_ROWS': '1e+06'}, 'COGNIGRAPH_CGQL_MAX_SOURCE_ROWS must be a whole number'),
        ('time-budget-unit', {'COGNIGRAPH_CGQL_TIME_BUDGET_MS': '5s'}, 'COGNIGRAPH_CGQL_TIME_BUDGET_MS must be a whole number'),
        ('lua-limit-exponent', {'COGNIGRAPH_LUA_INSTRUCTION_LIMIT': '1e6'}, 'COGNIGRAPH_LUA_INSTRUCTION_LIMIT must be a whole number'),
        ('storage-mode-case', {'COGNIGRAPH_STORAGE_MODE': 'Paged'}, 'COGNIGRAPH_STORAGE_MODE must be one of resident, paged'),
        ('cache-floor-not-a-number', {'COGNIGRAPH_QUERY_CACHE_SIMILARITY_FLOOR': 'nan'}, 'COGNIGRAPH_QUERY_CACHE_SIMILARITY_FLOOR must be a number from 0 to 1'),
        ('cache-store-without-path', {'COGNIGRAPH_QUERY_CACHE_BACKEND': 'persistent'}, 'COGNIGRAPH_QUERY_CACHE_PATH is required'),
        ('unknown-embedding-provider', {'COGNIGRAPH_EMBEDDING_PROVIDER': 'OpenAI'}, 'COGNIGRAPH_EMBEDDING_PROVIDER must be one of'),
        # A name nothing reads, and a setting with no effect in the mode.
        ('misspelt-name', {'COGNIGRAPH_AUTH_ENABLE': 'true'}, 'COGNIGRAPH_AUTH_ENABLE is not read by any CogniGraph program'),
        ('session-lifetime-without-secret', {'COGNIGRAPH_JWT_TTL_SECS': '600'}, 'COGNIGRAPH_JWT_TTL_SECS has no effect'),
    ]
    # A refused configuration exits with EX_CONFIG; the provider lanes below
    # still stop with a panic.
    refused = {name for name, _, _ in cases}
    if edition == 'community':
        cases += [('enterprise-directory', {'COGNIGRAPH_DATA_DIR': str(root / 'tenants')}, 'enterprise_feature_required'),
                  ('enterprise-cas', {'COGNIGRAPH_ARTIFACT_SOURCE': 'local-cas'}, 'enterprise_feature_required'),
                  ('enterprise-job-setting', {'COGNIGRAPH_JOB_MAX_ACTIVE_TOTAL': '10'}, 'enterprise_feature_required')]
    else:
        cases += [('invalid-completion-provider', {'COGNIGRAPH_COMPLETION_PROVIDER': 'invalid'}, 'Invalid completion configuration'),
                  ('invalid-judge-key', {'COGNIGRAPH_JUDGE_MODEL': 'synthetic-model'}, 'Invalid judge configuration'),
                  ('missing-cas-root', {'COGNIGRAPH_ARTIFACT_SOURCE': 'local-cas'}, 'COGNIGRAPH_ARTIFACT_CAS_ROOT'),
                  ('relative-cas-root', {'COGNIGRAPH_ARTIFACT_SOURCE': 'local-cas', 'COGNIGRAPH_ARTIFACT_CAS_ROOT': 'relative'}, 'must be absolute'),
                  ('two-storage-roots', {'COGNIGRAPH_DATA_DIR': str(root / 'tenants')}, 'COGNIGRAPH_NATIVE_PATH cannot be used with COGNIGRAPH_DATA_DIR')]
        refused.add('two-storage-roots')
    records = []
    for name, config, message in cases:
        directory = root / name
        directory.mkdir()
        env = {**protocol.probe.ENV, 'COGNIGRAPH_NATIVE_PATH': str(directory / 'store.redb'), **config}
        result = subprocess.run([binary], cwd=directory, env=env, text=True, capture_output=True, timeout=15)
        assert result.returncode != 0 and message in result.stderr, (name, result.returncode, result.stderr)
        if name in refused or message == 'enterprise_feature_required':
            assert result.returncode == 78, (name, result.returncode)
            assert 'panicked' not in result.stderr, (name, result.stderr)
        assert not list(directory.iterdir()), (name, 'startup rejection wrote files')
        assert not (root / 'tenants').exists(), 'rejected Community startup created tenant storage'
        records.append({'case': name, 'exit_nonzero': True, 'expected_error': message, 'no_storage_created': True})
    return records


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, required=True)
    parser.add_argument('--edition', choices=('community', 'enterprise'), required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    if args.output.exists():
        parser.error('output exists; choose a new capture path')
    binary = args.binary.resolve()
    fixture = ThreadingHTTPServer(('127.0.0.1', 0), protocol.probe.Embeddings)
    thread = threading.Thread(target=fixture.serve_forever, daemon=True)
    thread.start()
    report = {'check': 'native-readiness', 'edition': args.edition,
              'base_commit': subprocess.check_output(['git', 'rev-parse', 'HEAD'], cwd=ROOT, text=True).strip(),
              'binary_sha256': digest(binary), 'harness_sha256': digest(Path(__file__)),
              'protocol_sha256': digest(PROTOCOL), 'helper_sha256': digest(protocol.HELPER),
              'provider': 'deterministic loopback embedding stub; no hosted calls', 'runs': []}
    try:
        with tempfile.TemporaryDirectory(prefix='cg68-native-') as name:
            root = Path(name)
            report['configuration'] = rejected_configuration(binary, args.edition, root)
            for mode in protocol.MODES:
                directory = root / mode
                directory.mkdir()
                result = protocol.verify(binary, args.edition, mode, directory, f'http://127.0.0.1:{fixture.server_port}/v1')
                report['runs'].append(result)
                print(args.edition, mode, result['checks'], 'checks passed', flush=True)
    finally:
        fixture.shutdown()
        fixture.server_close()
        thread.join()
    with args.output.open('x') as output:
        output.write(json.dumps(report, indent=2) + '\n')
    print('PASS', args.edition, sum(r['checks'] for r in report['runs']), 'runtime checks,',
          len(report['configuration']), 'startup rejection cases;', args.output, flush=True)


if __name__ == '__main__':
    main()
