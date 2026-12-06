import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import tarfile

checkout, fixture, frozen, worker, launcher, evidence, archive = [
    Path(value).resolve(strict=True) for value in sys.argv[1:-1]
]
worker_sha = sys.argv[-1]
source = Path(__file__).with_name('zod-dependency-ledger.py')
spec = importlib.util.spec_from_file_location('zod_ledger', source)
ledger = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ledger)
output = evidence / 'zod-dependency-diagnostic'
output.mkdir()
env = {name: value for name, value in os.environ.items() if not name.startswith('GIT_')}
env.update(GIT_OPTIONAL_LOCKS='0', GIT_CONFIG_GLOBAL='/dev/null', GIT_CONFIG_NOSYSTEM='1',
           BUN_RUNTIME_TRANSPILER_CACHE_PATH='0')
workspace = fixture / '.semctx'
database = workspace / 'semctx.db'
state = workspace / 'verification-state.json'


def run(name, argv, request=None, diagnostic=None):
    child = subprocess.run(argv, cwd=fixture, env=env, input=request, capture_output=True, timeout=90)
    for suffix, data in [('stdout', child.stdout), ('stderr', child.stderr),
                         ('exit', f'{child.returncode}\n'.encode())]:
        (output / f'{name}.{suffix}').write_bytes(data)
    if diagnostic:
        assert child.returncode != 0 and not child.stdout and diagnostic in child.stderr
    else:
        child.check_returncode()
    return child


def rows(db_path):
    with sqlite3.connect(db_path.as_uri() + '?mode=ro&immutable=1', uri=True) as db:
        return {name: sorted(db.execute(f'SELECT * FROM {name}').fetchall(), key=repr)
                for name in ('nodes', 'edges', 'evidence', 'claims', 'task_frames', 'context_packs', 'meta')}


def snapshot():
    return {entry.name: entry.read_bytes() for entry in workspace.iterdir()}


def git(*args):
    return subprocess.check_output(['git', *args], cwd=fixture, env=env, timeout=30)


assert git('rev-parse', 'HEAD').strip() == b'bc85638ef017bd7561b2b6332c54492cace2d69e'
assert not git('status', '--porcelain=v1', '-z', '--untracked-files=all')
tracked = []
for name in ('package.json', 'package-lock.json'):
    raw = git('show', f'HEAD:{name}')
    assert (fixture / name).read_bytes() == raw
    tracked.append(json.loads(raw))
manifest, lock = tracked
assert archive.stat().st_size <= 2 * 1024 * 1024
payload = archive.read_bytes()
inventory, contents = ledger.archive_ledger(payload, manifest, lock)
dependencies = fixture / 'node_modules'
assert not dependencies.exists()
initial = snapshot()
assert set(initial) == {'config.json'}
dependencies.mkdir()
try:
    with tarfile.open(fileobj=io.BytesIO(payload), mode='r:gz') as package:
        for directory in inventory['directories']:
            (fixture / directory).mkdir(exist_ok=True)
        for path in inventory['files']:
            member = 'package/' + path.removeprefix('node_modules/zod/')
            with (fixture / path).open('xb') as destination:
                shutil.copyfileobj(package.extractfile(member), destination)
    ledger.verify_tree(fixture, inventory)
    trace_path = output / 'bun-trace.json'
    env['SEMCTX_TRACE_OUTPUT'] = str(trace_path)
    preload = output / 'trace.mjs'
    trace_module = Path(__file__).with_name('zod-dependency-trace.mjs').resolve(strict=True)
    preload.write_text(
        f"import ts from {json.dumps(str(checkout / 'node_modules/typescript/lib/typescript.js'))};\n"
        f"import {{ traceZodDependencyReads }} from {json.dumps(str(trace_module))};\n"
        "traceZodDependencyReads(ts);\n")
    stock = run('stock', ['bun', '--no-install', '--preload', preload,
                          checkout / 'apps/cli/src/index.ts', 'index', '--record', '--json', '--workers', '1'])
    assert not stock.stderr
    trace = json.loads(trace_path.read_bytes())
    ledger.assert_bun_trace(trace, inventory)
    def stock_observation(stdout, db_path, state_path):
        report = json.loads(stdout)
        seal = report['freshnessSeal']
        data = rows(db_path)
        meta = dict(data['meta'])
        state = json.loads(state_path.read_bytes())
        control = json.loads(meta['control_index_snapshot_v1'])
        plane = json.loads(meta['plane_a_index_snapshot_v1'])
        assert meta.pop('indexed_at') == seal.pop('indexedAt') == control.pop('capturedAt') == (
            plane.pop('capturedAt')) == state.pop('recordedAt')
        assert control.pop('planeAIndexSnapshotHash') == seal.pop('planeAIndexSnapshotHash') == (
            seal.pop('indexedPlaneAIndexSnapshotHash'))
        assert seal.pop('sealHash').startswith('sha256:')
        meta['control_index_snapshot_v1'] = control
        meta['plane_a_index_snapshot_v1'] = plane
        data['meta'] = meta
        return report, data, state

    assert stock_observation(stock.stdout, database, state) == stock_observation(
        (evidence / 'stock-index.stdout').read_bytes(), evidence / 'stock.db', evidence / 'stock-v3.json')
    request = json.loads((evidence / 'request.json').read_bytes())
    request['capture']['retainedDependencyInventory'] = {
        'files': sorted(inventory['files']), 'dirs': inventory['directories']}
    metadata = json.dumps(inventory, sort_keys=True, separators=(',', ':'))
    request['overlay'] = {'metadata': metadata, 'contents': contents}
    pin = hashlib.sha256(metadata.encode()).hexdigest()
    argv = [launcher, worker, worker_sha, pin, fixture, frozen, '--zod-dependency-diagnostic']
    before = snapshot()
    native = run('worker', argv, json.dumps(request).encode())
    observed = json.loads(native.stdout)['zodDependencyDiagnostic']
    assert observed == json.loads((evidence / 'worker.stdout').read_bytes())
    assert observed['claimVerdict'] == 'refused'
    reads = {path for op, path, result in trace['calls'] if op == 'readFile' and result is True}
    assert set(json.loads(native.stderr)['reads']) == reads
    declaration = 'node_modules/zod/v3/ZodError.d.cts'
    text = contents.pop(declaration)
    run('missing', argv, json.dumps(request).encode(), b'unexpected Zod diagnostic inventory')
    contents[declaration] = text
    request['capture']['retainedDependencyInventory']['files'].append(
        'node_modules/zod/v3/ZodError.cts')
    run('extra', argv, json.dumps(request).encode(), b'unexpected Zod diagnostic inventory')
    assert snapshot() == before
    ledger.verify_tree(fixture, inventory)
finally:
    shutil.rmtree(dependencies)
    database.unlink(missing_ok=True)
    state.unlink(missing_ok=True)
assert snapshot() == initial
assert not git('status', '--porcelain=v1', '-z', '--untracked-files=all')
(output / 'receipt.json').write_text(json.dumps({'ledgerSha256': pin, 'workerSha256': worker_sha,
                                                'bunReadPaths': len(reads), 'publication': False}))
