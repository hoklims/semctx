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
import tempfile

def compare_probe_observation(stock, native, request, stdout, ledger_pin):
    def canonical(calls):
        assert isinstance(calls, list) and 0 < len(calls) <= 4096
        records = set()
        for row in calls:
            assert isinstance(row, list) and len(row) == 3
            operation, path, outcome = row
            assert isinstance(path, str) and (
                path == 'node_modules/zod' or path.startswith('node_modules/zod/'))
            assert all(part not in ('', '.', '..') for part in path.split('/'))
            if operation == 'realpath':
                assert outcome == path
            else:
                assert operation in ('readFile', 'fileExists', 'directoryExists')
                assert type(outcome) is bool
            records.add((operation, path, outcome))
        assert len(records) == len(calls)
        return records

    assert stock['version'] == '5.9.3'
    assert native['engine'] == '15.8.62.23-rusty' and native['wasmGlobalAbsent'] is True
    payload = native['zodFilesystemProbeObservation']
    assert payload['requestSha256'] == hashlib.sha256(request).hexdigest()
    assert payload['stdoutSha256'] == hashlib.sha256(stdout).hexdigest()
    assert payload['ledgerSha256'] == ledger_pin
    reference = canonical(stock['calls'])
    observed = canonical(payload['calls'])
    assert observed == reference, (sorted(reference - observed), sorted(observed - reference))
    assert {operation for operation, _, _ in reference} == {
        'readFile', 'fileExists', 'directoryExists', 'realpath'}
    assert any(operation == 'fileExists' and outcome is False
               for operation, _, outcome in reference)
    reads = {path for operation, path, outcome in reference if operation == 'readFile' and outcome}
    assert sorted(reads) == native['reads']
    return len(reference), len(reads)


def test_probe_comparator():
    prefix = 'node_modules/zod'
    declaration = prefix + '/d.d.ts'
    calls = [
        ['readFile', declaration, True],
        ['fileExists', declaration, True],
        ['fileExists', prefix + '/d.ts', False],
        ['directoryExists', prefix, True],
        ['realpath', declaration, declaration],
    ]
    stock = {'version': '5.9.3', 'calls': calls}
    request, stdout, pin = b'input', b'output', 'ledger'
    native = {'engine': '15.8.62.23-rusty', 'wasmGlobalAbsent': True, 'reads': [declaration],
              'zodFilesystemProbeObservation': {
                  'requestSha256': hashlib.sha256(request).hexdigest(),
                  'stdoutSha256': hashlib.sha256(stdout).hexdigest(),
                  'ledgerSha256': pin, 'calls': [row.copy() for row in calls],
              }}
    assert compare_probe_observation(stock, native, request, stdout, pin) == (5, 1)
    for alteration in ('missing', 'changed', 'duplicate', 'extra', 'wrong-request'):
        changed = json.loads(json.dumps(native))
        payload = changed['zodFilesystemProbeObservation']
        if alteration == 'missing':
            del payload['calls'][2]
        elif alteration == 'changed':
            payload['calls'][2][2] = True
        elif alteration == 'duplicate':
            payload['calls'].append(payload['calls'][0])
        elif alteration == 'extra':
            payload['calls'].append(['directoryExists', prefix + '/absent', False])
        else:
            payload['requestSha256'] = hashlib.sha256(b'other').hexdigest()
        try:
            compare_probe_observation(stock, changed, request, stdout, pin)
        except AssertionError:
            continue
        raise AssertionError(f'accepted {alteration} probe evidence')
    print('Zod probe comparator validated')


if sys.argv[1:] == ['--self-test-probes']:
    test_probe_comparator()
    sys.exit(0)

def compare_retained_darwin(stock_trace, stock_report, stock_database, native):
    request = (native / 'request.json').read_bytes()
    stdout = (native / 'worker.stdout').read_bytes()
    observed = json.loads(stdout)
    sealed = json.loads(stock_report.read_bytes())['freshnessSeal']
    with sqlite3.connect(stock_database.resolve().as_uri() + '?mode=ro&immutable=1', uri=True) as db:
        metadata = dict(db.execute('SELECT key, value FROM meta'))
    assert observed['snapshot'] == json.loads(metadata['plane_a_index_snapshot_v1'])
    assert observed['references'] == json.loads(metadata['plane_a_unresolved_reference_index_v1'])
    for coordinate in ('repositoryGraphHash', 'analysisInputHash', 'toolVersion'):
        assert observed[coordinate] == sealed[coordinate], coordinate
    probes, reads = compare_probe_observation(
        json.loads(stock_trace.read_bytes()),
        json.loads((native / 'worker.stderr').read_bytes()), request, stdout,
        '2199e32d18905dace65ccf9ce3b951cd3bd708be187592b76f2de1c9e9c4ba91')
    return {'probes': probes, 'reads': reads, 'snapshotEqual': True, 'referencesEqual': True}

def replay_installed_darwin_record(cli, fixture, frozen, worker, output, database, state, ledger, env):
    reference = output / 'installed-record-stock'
    reference.mkdir()
    for suffix in ('exit', 'stdout', 'stderr'):
        os.link(output / f'stock.{suffix}', reference / f'stock-index.{suffix}')
    database.rename(reference / 'stock.db')
    state.rename(reference / 'stock-v3.json')
    observed = json.loads((reference / 'stock-index.stdout').read_bytes())
    (reference / 'receipt.json').write_text(json.dumps({
        'fixtureHead': observed['freshnessSeal']['headAtCapture'],
    }) + '\n')
    record_evidence = output / 'installed-record-cli'
    record_evidence.mkdir()
    with tempfile.TemporaryDirectory(prefix='installed-zod-cli-', dir=output.parent) as scratch:
        bundle = Path(scratch)
        assets = bundle / 'libexec/v8-inputs'
        assets.mkdir(parents=True)
        members = [(cli, bundle / 'semctx'), (worker, assets.parent / 'v8-overlay'),
                   (ledger, assets / 'installed-zod-inventory.json')]
        members.extend((frozen / name, assets / name) for name in (
            'analyzer.js', 'typescript.js', 'sdk.json', 'installed-zod-claim-proof.js'))
        for source, target in members:
            os.link(source, target)
        def digests():
            return {str(target.relative_to(bundle)): hashlib.sha256(target.read_bytes()).hexdigest()
                    for _, target in members}
        before = digests()
        witness = Path(__file__).with_name('record-cli-witness.py')
        subprocess.run([sys.executable, '-B', witness, bundle, fixture, reference, record_evidence,
                        '--installed-zod', '--darwin-suspended'], env=env, check=True, timeout=180)
        assert before == digests()
        (record_evidence / 'package-sha256.json').write_text(json.dumps(before) + '\n')


if sys.argv[1:2] == ['--compare-retained-darwin']:
    print(json.dumps(compare_retained_darwin(*map(Path, sys.argv[2:]))))
    sys.exit(0)

installed_claims = sys.argv[1:2] == ['--installed-claims-linux']
if installed_claims:
    sys.argv.pop(1)
    assert sys.platform == 'linux'
checkout, fixture, frozen, worker, launcher_arg, evidence, archive = [
    value for value in sys.argv[1:-1]
]
checkout, fixture, frozen, worker, evidence, archive = [
    Path(value).resolve(strict=True) for value in (checkout, fixture, frozen, worker, evidence, archive)
]
launcher = launcher_arg if installed_claims else Path(launcher_arg).resolve(strict=True)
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
    if installed_claims:
        argv = ['docker', 'run', '--rm', '--pull=never', '-i', '--platform=linux/arm64',
                '--network=none', '--read-only', '--memory=1536m', '--memory-swap=1536m',
                '--mount', f'type=bind,src={worker},dst=/v8-overlay,readonly',
                '--mount', f'type=bind,src={frozen},dst=/frozen,readonly', launcher, 'sh', '-ec',
                'test ! -e "$1"; test "$(getconf GNU_LIBC_VERSION)" = "glibc 2.17"; '
                'printf "%s  /v8-overlay\\n" "$3" | sha256sum --check --status; '
                'exec env -i PATH= LC_ALL=C TZ=UTC /v8-overlay "$2" "$1" /frozen --installed-zod-claim-proof',
                'sh', fixture, pin, worker_sha]
    else:
        argv = [launcher, worker, worker_sha, pin, fixture, frozen, '--zod-dependency-diagnostic']
    before = snapshot()
    if retained_witness := env.get('SEMCTX_ZOD_DARWIN_WITNESS'):
        assert sys.platform == 'darwin' and not installed_claims
        retained_ledger = output / 'retained-darwin-ledger.json'
        retained_ledger.write_text(metadata, encoding='utf-8')
        retained_output = output / 'retained-darwin'
        at = json.loads(stock.stdout)['freshnessSeal']['indexedAt']
        run('retained-darwin-launch', [
            retained_witness, fixture, at, worker, str(worker.stat().st_size), worker_sha,
            env['SEMCTX_ZOD_DARWIN_CDHASH'], frozen, retained_ledger, retained_output])
        receipt = compare_retained_darwin(trace_path, output / 'stock.stdout', database, retained_output)
        (output / 'retained-darwin-receipt.json').write_text(json.dumps(receipt) + '\n')
        assert snapshot() == before
    request_bytes = json.dumps(request).encode()
    native = run('worker', argv, request_bytes)
    native_trace = json.loads(native.stderr)
    observed = json.loads(native.stdout)
    if installed_claims:
        proof_pin = (Path(__file__).parent / 'driver/installed-zod-claim-proof.sha256').read_text().strip()
        assert native_trace['installedZodClaimProof'] == {
            'requestSha256': hashlib.sha256(request_bytes).hexdigest(),
            'stdoutSha256': hashlib.sha256(native.stdout).hexdigest(),
            'ledgerSha256': pin, 'proofModuleSha256': proof_pin,
            'partition': {'contractClaims': 20, 'behaviorClaims': 22, 'reciprocalPairs': 38},
        }
    else:
        observed = observed['zodDependencyDiagnostic']
    assert observed == json.loads((evidence / 'worker.stdout').read_bytes())
    assert observed['claimVerdict'] == 'refused'
    probe_count, read_count = compare_probe_observation(
        trace, native_trace, request_bytes, native.stdout, pin,
    )
    declaration = 'node_modules/zod/v3/ZodError.d.cts'
    text = contents.pop(declaration)
    run('missing', argv, json.dumps(request).encode(), b'unexpected Zod diagnostic inventory')
    contents[declaration] = text
    request['capture']['retainedDependencyInventory']['files'].append(
        'node_modules/zod/v3/ZodError.cts')
    run('extra', argv, json.dumps(request).encode(), b'unexpected Zod diagnostic inventory')
    assert snapshot() == before
    ledger.verify_tree(fixture, inventory)
    if installed_record_cli := env.get('SEMCTX_ZOD_DARWIN_RECORD_CLI'):
        assert retained_witness and not installed_claims
        replay_installed_darwin_record(Path(installed_record_cli), fixture, frozen, worker, output,
                                       database, state, retained_ledger, env)
        assert snapshot() == initial
        ledger.verify_tree(fixture, inventory)
finally:
    shutil.rmtree(dependencies)
    database.unlink(missing_ok=True)
    state.unlink(missing_ok=True)
assert snapshot() == initial
assert not git('status', '--porcelain=v1', '-z', '--untracked-files=all')
(output / 'receipt.json').write_text(json.dumps({'ledgerSha256': pin, 'workerSha256': worker_sha,
                                                'bunReadPaths': read_count, 'bunResolverProbes': probe_count, 'installedClaimProofCompared': installed_claims,
                                                'publication': bool(installed_record_cli)}))
