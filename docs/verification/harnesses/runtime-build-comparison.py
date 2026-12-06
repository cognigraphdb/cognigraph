"""Comparison of CogniGraph container images under concurrent load.

Starts each image as the packaged check does (read-only root, no capabilities,
a private volume), drives the same fixed work at it over HTTP, and reads what
the server process itself used from /proc through a helper container, so the
figures do not depend on how fast this Python client is:

- wall seconds per phase (client included, so only a coarse signal);
- server CPU seconds per phase (user plus system, PID 1 and its threads);
- resident memory after the run and its peak.

Images run in alternating rounds. The report holds medians and ranges and no
passwords, tokens or document text. It answers "does one build cost clearly
more than another for the same work", not "how fast is the product".

    python3 docs/verification/harnesses/runtime-build-comparison.py \\
        --rounds 5 --output target/runtime-comparison.json IMAGE [IMAGE ...]
"""
import argparse
import http.client
import json
from pathlib import Path
import platform
import random
import secrets
import statistics
import subprocess
import threading
import time

# Digest-pinned busybox, the same helper as scripts/lib/docker.ts (a test keeps them equal).
HELPER = 'busybox:1.37@sha256:bdf57e528e45e4433820e045b29b4597825a1c9e38353532d90a01445013f82e'

WORDS = [f'w{n:03d}' for n in range(400)]
WRITERS, WRITES_EACH = 8, 500
READERS, POINT_READS_EACH, QUERIES_EACH, SEARCHES_EACH = 16, 500, 150, 150
SCRIPTERS, SCRIPTS_EACH = 8, 100
DOCUMENTS = WRITERS * WRITES_EACH
# Allocation-heavy on the Lua side, then one query through the host binding.
SCRIPT = '''
local parts = {}
for i = 1, 2000 do parts[i] = string.format("%05d-%s", (i * 7919) % 2000, "x") end
table.sort(parts)
local rows = graph.query("FOR d IN bench FILTER d.n >= @floor SORT d.n LIMIT 20 RETURN d.n", {floor = FLOOR})
return {#table.concat(parts, ","), #rows}
'''


def output(*args):
    return subprocess.run(args, check=True, capture_output=True, text=True).stdout.strip()


class Client:
    def __init__(self, port, token=None):
        self.connection = http.client.HTTPConnection('127.0.0.1', port, timeout=120)
        self.token = token

    def call(self, method, path, body=None):
        headers = {'Content-Type': 'application/json'}
        if self.token:
            headers['Authorization'] = f'Bearer {self.token}'
        self.connection.request(method, path, None if body is None else json.dumps(body), headers)
        response = self.connection.getresponse()
        data = response.read()
        if response.status >= 300:
            raise RuntimeError(f'{method} {path}: HTTP {response.status}')
        return json.loads(data) if data else None


def process_usage(container):
    """CPU seconds and memory of the server (PID 1 of the container)."""
    stat, status = output('docker', 'run', '--rm', f'--pid=container:{container}', HELPER,
                          'sh', '-c', 'cat /proc/1/stat; echo ---; cat /proc/1/status').split('---')
    fields = stat.rsplit(')', 1)[1].split()  # after the command name: field 3 onwards
    ticks = int(fields[11]) + int(fields[12])  # utime + stime
    memory = {line.split(':')[0]: int(line.split()[1]) for line in status.splitlines()
              if line.startswith(('VmRSS', 'VmHWM'))}
    return ticks / 100, memory  # USER_HZ is 100 on Linux


def fan_out(clients, work):
    errors, lock = [], threading.Lock()

    def run(index):
        try:
            work(index)
        except Exception as error:  # noqa: BLE001
            with lock:
                errors.append(repr(error))

    threads = [threading.Thread(target=run, args=(index,)) for index in range(clients)]
    started = time.perf_counter()
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()
    if errors:
        raise RuntimeError(errors[0])
    return time.perf_counter() - started


def measure(image, docker_platform):
    password = secrets.token_urlsafe(24)
    create = ['docker', 'create', '--read-only', '--cap-drop=ALL', '--mount', 'type=volume,target=/data',
              '--security-opt=no-new-privileges', '--publish', '127.0.0.1::3000',
              '--name', f'cognigraph-qa-compare-{secrets.token_hex(4)}',
              '--env', 'COGNIGRAPH_AUTH_ENABLED=true', '--env', f'COGNIGRAPH_ADMIN_PASSWORD={password}',
              '--env', f'COGNIGRAPH_JWT_SECRET={secrets.token_urlsafe(32)}',
              '--env', 'COGNIGRAPH_EMBEDDING_PROVIDER=none']
    if docker_platform:
        create += ['--platform', docker_platform]
    container = output(*create, image)
    try:
        output('docker', 'start', container)
        port = int(output('docker', 'port', container, '3000/tcp').split(':')[-1])
        deadline = time.time() + 120
        while True:
            try:
                Client(port).call('GET', '/health')
                break
            except (OSError, RuntimeError, http.client.HTTPException):
                if time.time() > deadline:
                    raise
                time.sleep(0.3)
        token = Client(port).call('POST', '/api/auth/login',
                                  {'username': 'admin', 'password': password})['token']
        Client(port, token).call('POST', '/api/collections', {'name': 'bench', 'type': 'document'})

        def write(index):
            client, generator = Client(port, token), random.Random(index)
            for n in range(WRITES_EACH):
                client.call('POST', '/api/documents', {
                    'collection': 'bench', '_key': f'k{index}-{n}', 'n': index * WRITES_EACH + n,
                    'text': ' '.join(generator.choices(WORDS, k=120))})

        def point_read(index):
            client, generator = Client(port, token), random.Random(100 + index)
            for _ in range(POINT_READS_EACH):
                key = f'k{generator.randrange(WRITERS)}-{generator.randrange(WRITES_EACH)}'
                client.call('GET', f'/api/documents/bench/{key}')

        def query(index):
            client, generator = Client(port, token), random.Random(200 + index)
            for _ in range(QUERIES_EACH):
                client.call('POST', '/api/search/query', {
                    'query': 'FOR d IN bench FILTER d.n >= @floor SORT d.n DESC LIMIT 50 RETURN d',
                    'bind_vars': {'floor': generator.randrange(DOCUMENTS)}})

        def search(index):
            client, generator = Client(port, token), random.Random(300 + index)
            for _ in range(SEARCHES_EACH):
                client.call('POST', '/api/search/text', {
                    'collection': 'bench', 'query': ' '.join(generator.choices(WORDS, k=3)),
                    'fields': ['text'], 'limit': 20})

        def script(index):
            client, generator = Client(port, token), random.Random(400 + index)
            for _ in range(SCRIPTS_EACH):
                client.call('POST', '/api/lua/execute', {
                    'script': SCRIPT.replace('FLOOR', str(generator.randrange(DOCUMENTS)))})

        result = {}
        phases = (('write', WRITERS, write), ('point_read', READERS, point_read),
                  ('cgql', READERS, query), ('text_search', READERS, search),
                  ('lua', SCRIPTERS, script))
        for name, clients, work in phases:
            if name == 'text_search':
                search(999)  # the one index build stays outside the timed phase
            cpu_before, _ = process_usage(container)
            wall = fan_out(clients, work)
            cpu_after, memory = process_usage(container)
            result[f'{name}_wall_s'] = wall
            result[f'{name}_cpu_s'] = cpu_after - cpu_before
        result['rss_mib'] = memory['VmRSS'] / 1024
        result['peak_rss_mib'] = memory['VmHWM'] / 1024
        return result
    finally:
        subprocess.run(['docker', 'rm', '--force', '--volumes', container], check=True,
                       stdout=subprocess.DEVNULL)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument('--rounds', type=int, default=5)
    parser.add_argument('--platform', help='Docker platform of the images, when not the host one')
    parser.add_argument('--output', type=Path)
    parser.add_argument('images', nargs='+')
    args = parser.parse_args()
    rounds = {image: [] for image in args.images}
    for number in range(args.rounds):
        for image in args.images:
            rounds[image].append(measure(image, args.platform))
            print(f'round {number + 1}/{args.rounds} {image}: done', flush=True)
    report = {
        'host': {'machine': platform.machine(), 'system': platform.system(),
                 'docker': output('docker', 'version', '--format', '{{.Server.Version}}'),
                 'image_platform': args.platform or 'host default'},
        'work': {'documents': DOCUMENTS, 'writers': WRITERS, 'readers': READERS,
                 'point_reads': READERS * POINT_READS_EACH, 'cgql_queries': READERS * QUERIES_EACH,
                 'text_searches': READERS * SEARCHES_EACH, 'lua_scripts': SCRIPTERS * SCRIPTS_EACH,
                 'rounds': args.rounds},
        'images': {},
    }
    for image, rows in rounds.items():
        image_id = output('docker', 'image', 'inspect', '--format', '{{.Id}}', image)
        summary = {key: {'median': round(statistics.median(row[key] for row in rows), 3),
                         'min': round(min(row[key] for row in rows), 3),
                         'max': round(max(row[key] for row in rows), 3)} for key in rows[0]}
        report['images'][image] = {'id': image_id, 'summary': summary}
        print(f'\n{image} ({image_id[7:19]})')
        for key, value in summary.items():
            print(f"  {key:22} median {value['median']:9.3f}   range {value['min']:.3f} to {value['max']:.3f}")
    if args.output:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(json.dumps(report, indent=2) + '\n')


if __name__ == '__main__':
    main()
