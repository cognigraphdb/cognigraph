"""HTTP probe helpers for the Python live checks that have not moved to Bun.

The platform smoke, the dependency upgrade check and the ArangoDB dump import
harness load this file by path. The live edition check itself is
scripts/check-editions-live.ts, on the Bun probe in scripts/lib/probe.ts.
"""
from contextlib import contextmanager
import json
import os
import signal
import socket
import subprocess
import tempfile
import time
from urllib.error import HTTPError
from urllib.request import Request, urlopen

PASSWORD = 'synthetic-cg45-password'
SECRET = 'synthetic-cg45-jwt-secret'
ENV = {k: v for k, v in os.environ.items() if not k.startswith(
    ('COGNIGRAPH_', 'OPENAI_', 'GEMINI_', 'DEEPSEEK_', 'ZHIPU_', 'OLLAMA_', 'ARANGO_'))}


def port():
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0))
        return sock.getsockname()[1]


def http(base, path, body=None, token=None, method=None, status=200):
    headers = {'Content-Type': 'application/json'}
    if token:
        headers['Authorization'] = 'Bearer ' + token
    request = Request(base + path, data=None if body is None else json.dumps(body).encode(),
                      headers=headers, method=method)
    try:
        response = urlopen(request, timeout=10)
    except HTTPError as error:
        response = error
    with response:
        result = response.read()
        assert response.status == status, (path, response.status, result.decode())
        return json.loads(result) if result else None


@contextmanager
def server(binary, directory, config):
    listen = port()
    env = {**ENV, 'COGNIGRAPH_PORT': str(listen), 'COGNIGRAPH_HOST': '127.0.0.1',
           'COGNIGRAPH_AUTH_ENABLED': 'true', 'COGNIGRAPH_ADMIN_PASSWORD': PASSWORD,
           'COGNIGRAPH_HOST_ADMIN_PASSWORD': PASSWORD, 'COGNIGRAPH_JWT_SECRET': SECRET,
           'COGNIGRAPH_CGQL_MUTATIONS_ENABLED': 'true', **config}
    with tempfile.TemporaryFile(mode='w+') as log:
        process = subprocess.Popen([binary], cwd=directory, env=env, stdout=log, stderr=log)
        base = f'http://127.0.0.1:{listen}'
        try:
            for _ in range(100):
                if process.poll() is not None:
                    log.seek(0)
                    raise RuntimeError(log.read())
                try:
                    http(base, '/health/database')
                    break
                except OSError:
                    time.sleep(0.1)
            else:
                raise RuntimeError('server readiness timed out')
            yield base
        finally:
            if process.poll() is None:
                process.send_signal(signal.SIGTERM)
                try:
                    process.wait(timeout=15)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()
                    raise RuntimeError('server did not shut down cleanly')
            assert process.returncode == 0, process.returncode


def login(base, username='admin'):
    return http(base, '/api/auth/login', {'username': username, 'password': PASSWORD})['token']


def cli(binary, base, command, token=None, success=True):
    args = [binary, '--url', base]
    if token:
        args += ['--token', token]
    result = subprocess.run(args + command, env=ENV, capture_output=True, text=True, timeout=15)
    assert (result.returncode == 0) == success, (command, result.stdout, result.stderr)
    if not success:
        assert 'enterprise_feature_required' in result.stderr, result.stderr
    return result.stdout
