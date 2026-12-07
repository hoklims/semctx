from contextlib import closing, contextmanager
from pathlib import Path
import hashlib
import json
import os
import select
import shutil
import sqlite3
import stat
import subprocess
import sys
import tempfile
import time
import uuid

checkout, frozen, fixture, compiler, probe, binary, evidence = [Path(arg).resolve(strict=True) for arg in sys.argv[1:-2]]
image, binary_sha = sys.argv[-2:]

def digest(data):
    return hashlib.sha256(data).hexdigest()

def stage(name, argv, *, cwd=probe, stdin=None, env=None, expected=0, retain=True, container=None):
    started = time.monotonic()
    try:
        proc = subprocess.run(argv, cwd=cwd, input=stdin, env=env, capture_output=True, timeout=90)
    except subprocess.TimeoutExpired as failure:
        if container is not None:
            subprocess.run(['docker', 'rm', '-f', container], capture_output=True, timeout=15, check=False)
        (evidence / f'{name}.stdout').write_bytes(failure.stdout or b'')
        (evidence / f'{name}.stderr').write_bytes(failure.stderr or b'')
        (evidence / f'{name}.exit').write_text('timeout\n')
        raise
    if retain:
        (evidence / f'{name}.stdout').write_bytes(proc.stdout)
    (evidence / f'{name}.stderr').write_bytes(proc.stderr)
    (evidence / f'{name}.exit').write_text(f'{proc.returncode}\n')
    assert proc.returncode == expected, (name, proc.returncode)
    return proc, time.monotonic() - started

def repository_snapshot(*, physical=False):
    entries = {}
    pending = [fixture]
    observed_bytes = 0
    while pending:
        path = pending.pop()
        assert len(entries) < 4096
        mode = path.lstat().st_mode
        if stat.S_ISDIR(mode):
            pending.extend(child for child in path.iterdir()
                           if not (physical and child == fixture / 'node_modules'))
            value = None
        else:
            assert stat.S_ISREG(mode), path
            observed_bytes += path.stat().st_size
            assert observed_bytes <= 16 * 1024 * 1024
            value = digest(path.read_bytes())
        entries[path.relative_to(fixture).as_posix()] = (mode, value)
    return entries

def sqlite_observation(database):
    with closing(sqlite3.connect(database.as_uri() + '?mode=ro&immutable=1', uri=True)) as db:
        db.row_factory = sqlite3.Row
        tables = {}
        for table in ('nodes', 'edges', 'evidence', 'claims', 'meta', 'task_frames', 'context_packs'):
            tables[table] = [dict(row) for row in db.execute(f'SELECT * FROM {table} ORDER BY 1')]
        return {
            'schema': [dict(row) for row in db.execute("SELECT type,name,tbl_name,sql FROM sqlite_master ORDER BY type,name")],
            'tables': tables,
        }

def normalize_sqlite(observation):
    fields = {'tags', 'evidence', 'metadata', 'subject_node_ids', 'evidence_ids'}
    return {
        'schema': observation['schema'],
        'tables': {
            table: [{key: json.loads(value) if key in fields or
                     (table == 'meta' and key == 'value' and row['key'].startswith(('control_', 'plane_a_')))
                     else value for key, value in row.items()} for row in rows]
            for table, rows in observation['tables'].items()
        },
    }

def require_publication_claims(candidate):
    claim_input = json.dumps({'retained': capture['files'], 'observation': candidate}, separators=(',', ':')).encode()
    stage('publication-claims', [bun, '--no-install', Path(__file__).with_name('check-publication-claim-admission.ts')],
          cwd=checkout, stdin=claim_input)

def require_protocol_probes(calls, reported_reads, metadata, contents):
    assert isinstance(calls, list) and 0 < len(calls) <= 4096
    directories = set(metadata['directories'])
    seen = set()
    reads = set()
    for operation, name, outcome in calls:
        parts = name.split('/')
        assert len(name) <= 1024 and '\\' not in name and parts[0] == 'node_modules'
        assert not any(part in ('', '.', '..') for part in parts)
        assert (operation, name) not in seen
        seen.add((operation, name))
        if operation == 'fileExists':
            assert outcome is (name in metadata['files'])
        elif operation == 'directoryExists':
            assert outcome is (name in directories)
        elif operation == 'realpath':
            assert outcome == name and (name in metadata['files'] or name in directories)
        else:
            assert operation == 'readFile' and outcome is (name in contents)
            assert name not in metadata['files'] or outcome
            if outcome:
                reads.add(name)
    assert reported_reads == sorted(reads)


def publication_observation(native, reference):
    candidate = json.loads(native.stdout)
    verdict = candidate.pop('claimVerdict')
    assert verdict == 'direct-types'
    assert json.dumps(candidate, sort_keys=True) == json.dumps(json.loads(reference.stdout), sort_keys=True)
    rows = candidate['rows']
    assert set(rows) == {'graph', 'evidence', 'claims'}
    assert rows['graph']['nodes'] and rows['evidence']
    return candidate, verdict

def read_timed_line(pipe, timeout, limit):
    deadline = time.monotonic() + timeout
    descriptor = pipe.fileno()
    raw = bytearray()
    while not raw.endswith(b'\n'):
        remaining = deadline - time.monotonic()
        if remaining <= 0 or not select.select([descriptor], [], [], remaining)[0]:
            raise TimeoutError('Rust held flat proof timed out')
        chunk = os.read(descriptor, min(64 * 1024, limit + 1 - len(raw)))
        if not chunk:
            if raw:
                raise ValueError('incomplete Rust held flat proof')
            return b''
        raw.extend(chunk)
        if len(raw) > limit or b'\n' in chunk[:-1]:
            raise ValueError('invalid Rust held flat proof frame')
    return bytes(raw)


@contextmanager
def retained_arm64_test_proof(reference, dependency):
    executable = os.environ.get('SEMCTX_MUSL_TS_ARM64_RUST_FLAT_TEST_BINARY')
    if not executable:
        yield None
        return
    assert arm64_test_protocol and physical_proof
    worker_bytes = str(binary.stat().st_size)
    with subprocess.Popen(
        [executable, fixture, timestamp, binary, worker_bytes, binary_sha, frozen],
        cwd=fixture, env=git_env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    ) as process:
        try:
            raw = read_timed_line(process.stdout, timeout=60, limit=17 * 1024 * 1024)
            if not raw:
                _, stderr = process.communicate(timeout=10)
                raise AssertionError(stderr.decode())
            observed = json.loads(raw)
            assert observed.pop('claimVerdict') == 'direct-types'
            assert json.dumps(observed, sort_keys=True) == json.dumps(json.loads(reference.stdout), sort_keys=True)
            original = dependency.read_bytes()
            inode = dependency.stat().st_ino
            yield {'workerSha256': binary_sha, 'observationSha256': digest(raw),
                   'sameRootBunDTO': True, 'sameBytesReplacementRefused': True}
            assert dependency.read_bytes() == original and dependency.stat().st_ino != inode
            stdout, stderr = process.communicate(b'revalidate\n', timeout=30)
            assert process.returncode == 1 and not stdout, process.returncode
            assert b'retained overlay input changed: node_modules/type-fest/package.json' in stderr
        finally:
            if process.poll() is None:
                process.kill()
                process.wait()


def shadow_sqlite(worker_response, stock, seal, revalidate, dependency, *, replace_dependency):
    adapter = Path(os.environ['SEMCTX_MUSL_TS_SQLITE_SHADOW'])
    at, = [row['value'] for row in stock['tables']['meta'] if row['key'] == 'indexed_at']
    direct = os.environ.get('SEMCTX_MUSL_TS_DIRECT_SHADOW') == '1'
    record = os.environ.get('SEMCTX_MUSL_TS_RECORD_SHADOW') == '1'
    if record:
        assert direct and stock_record is not None
    environment = git_env
    if direct:
        environment = {**git_env, 'SEMCTX_SHADOW_V8_MEMBER': str(binary),
                       'SEMCTX_SHADOW_V8_LENGTH': str(binary.stat().st_size), 'SEMCTX_SHADOW_V8_SHA256': binary_sha,
                       'SEMCTX_SHADOW_V8_LEDGER': str(probe / 'inventory.json'), 'SEMCTX_SHADOW_V8_FROZEN': str(frozen)}
    if record:
        environment['SEMCTX_SHADOW_V8_RECORD'] = '1'
    with tempfile.TemporaryDirectory(dir=evidence, prefix='sqlite-shadow-') as scratch:
        shadow = Path(scratch)
        workspace = shadow / '.semctx'
        workspace.mkdir()
        expected = set()
        if record:
            shadow_config = workspace / 'config.json'
            shadow_config.write_bytes(config.read_bytes())
            expected.add(shadow_config)
        with subprocess.Popen([adapter, fixture, shadow, at], cwd=fixture, env=environment,
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as process:
            try:
                if not direct:
                    process.stdin.write(worker_response.rstrip(b'\n') + b'\n')
                    process.stdin.flush()
                assert select.select([process.stdout], [], [], 60 if direct else 30)[0], 'SQLite shadow stage timed out'
                line = process.stdout.readline()
                if not line:
                    _, stderr = process.communicate(timeout=10)
                    raise AssertionError(stderr.decode())
                reply = json.loads(line)
                assert reply['seal'] == seal
                database = Path(reply['database'])
                assert database.parent.parent == workspace
                assert not (workspace / 'semctx.db').exists()
                assert normalize_sqlite(sqlite_observation(database)) == normalize_sqlite(stock)
                staged_digest = digest(database.read_bytes())
                if record:
                    process.stdin.write(b'approve\n')
                    process.stdin.flush()
                    assert select.select([process.stdout], [], [], 30)[0], 'verification stage timed out'
                    line = process.stdout.readline()
                    if not line:
                        _, stderr = process.communicate(timeout=10)
                        raise AssertionError(stderr.decode())
                    assert json.loads(line)['verification'] == stock_record['verification']
                    assert not (workspace / 'verification-state.json').exists()
                    assert digest((workspace / 'semctx.db').read_bytes()) == staged_digest

                if replace_dependency:
                    with tempfile.NamedTemporaryFile(dir=dependency.parent, delete=False) as replacement:
                        replacement.write(dependency.read_bytes())
                    os.replace(replacement.name, dependency)
                    try:
                        revalidate()
                    except ValueError as error:
                        assert str(error) == f'late retained input: {dependency}'
                    else:
                        raise AssertionError('late dependency replacement admitted')
                else:
                    assert repository_snapshot(physical=True) == before
                    revalidate()
                stdout, stderr = process.communicate(b'refuse\n' if replace_dependency and not direct else b'approve\n', timeout=30)
                assert not stdout
                if replace_dependency:
                    assert process.returncode == 1 and b'retained input changed' in stderr
                    assert set(workspace.iterdir()) == expected | ({workspace / 'semctx.db'} if record else set())
                else:
                    assert process.returncode == 0 and not stderr
                    expected.add(workspace / 'semctx.db')
                    if record:
                        state = workspace / 'verification-state.json'
                        assert state.read_bytes() == (evidence / 'stock-v3.json').read_bytes()
                        expected.add(state)
                    assert set(workspace.iterdir()) == expected
                if record:
                    assert shadow_config.read_bytes() == config.read_bytes()
                if record or not replace_dependency:
                    assert digest((workspace / 'semctx.db').read_bytes()) == staged_digest
                return staged_digest
            finally:
                if process.poll() is None:
                    process.kill()
                    process.wait()

fixture_head = '3ad702542b620506aef816470dda55973d222e3d'
git_env = {key: value for key, value in os.environ.items() if not key.startswith('GIT_')}
git_env.update(GIT_OPTIONAL_LOCKS='0', GIT_CONFIG_GLOBAL='/dev/null', GIT_CONFIG_NOSYSTEM='1')
def git(*args):
    return subprocess.check_output(['git', *args], cwd=fixture, env=git_env, timeout=30)

assert git('rev-parse', 'HEAD').decode().strip() == fixture_head
assert not git('status', '--porcelain=v1', '--untracked-files=all')
assert not (fixture / 'node_modules').exists()

producer = checkout / 'rust/legacy-typescript-preview'
rows = (producer / 'producer-inputs').read_text(encoding='ascii').splitlines()
pins = {name: checksum for checksum, name in (row.split(' ') for row in rows)}
assert len(rows) == 3 and set(pins) == {'analyzer.js', 'sdk.json', 'typescript.js'}
for name, checksum in pins.items():
    assert digest((frozen / name).read_bytes()) == checksum
assert digest(compiler.read_bytes()) == pins['typescript.js']
assert pins['typescript.js'] == '3ae902c92cc44dace175c0e69e13a4b0899f6983c6121d76b9ab8dd5795e7675'
assert pins['sdk.json'] == '93ed51ef63177ec3469656890b6d8788280dd5022473db4a86c53d95e3d21fdc'
before = repository_snapshot()

platform = os.environ.get('SEMCTX_MUSL_PLATFORM', 'linux/arm64')
platform_name = {'linux/arm64': 'Linux ARM64 musl', 'linux/amd64': 'Linux x64 musl'}[platform]
publication = os.environ.get('SEMCTX_MUSL_TS_PUBLICATION_DTO') == '1'
held_proof = os.environ.get('SEMCTX_MUSL_TS_HELD_CAPTURE') == '1'
physical_proof = held_proof and os.environ.get('SEMCTX_MUSL_TS_PHYSICAL_CAPTURE') == '1'
record_proof = physical_proof and os.environ.get('SEMCTX_MUSL_TS_RECORD_SHADOW') == '1'
arm64_test_protocol = os.environ.get('SEMCTX_MUSL_TS_ARM64_FLAT_TEST_PROTOCOL') == '1'
if arm64_test_protocol:
    assert platform == 'linux/arm64' and publication and physical_proof
    proof_pin = (Path(__file__).parent / 'driver/flat-test-coverage.sha256').read_text().strip()
    assert digest((frozen / 'flat-test-coverage.js').read_bytes()) == proof_pin
stock_record = None
root = str(fixture)
timestamp = '2026-12-03T14:51:28.238Z'
bun = shutil.which('bun')
assert bun
env = dict(os.environ, BUN_RUNTIME_TRANSPILER_CACHE_PATH='0', SEMCTX_REFERENCE_ROOT=str(checkout),
           SEMCTX_REFERENCE_COMPILER=str(compiler), SEMCTX_TS_OVERLAY_REALPATH='1')
declarations, _ = stage('vendor-bun', [sys.executable, probe / 'overlay.py', '--declarations'], retain=False)
reference, reference_wall = stage('bun', [bun, '--no-install', '--preload', probe / 'virtual-system.linux.ts',
                                          probe / 'reference.linux.ts', fixture, timestamp],
                                  cwd=fixture, stdin=declarations.stdout, env=env)
assert repository_snapshot() == before
expected_reads = json.loads((probe / 'expected-read-paths.json').read_text(encoding='ascii'))
ref_trace = json.loads(reference.stderr)
assert len(expected_reads) == 463
assert ref_trace['version'] == '5.9.3' and ref_trace['unsupported'] == [] and ref_trace['accessed'] == expected_reads

overlay_stage, _ = stage('vendor-native', [sys.executable, probe / 'overlay.py', '--rust'], retain=False)
overlay = json.loads(overlay_stage.stdout)
metadata = json.loads(overlay['metadata'])
overlay_pin = digest(overlay['metadata'].encode('ascii'))
assert overlay_pin == '25c5b5920b5f9075aca0009335f0b11b52fc86fa5624db7cda1e5be548c0ece2'
files, fixture_reads, inventory_only, inventory = [], {}, {}, []
opaque = {'.editorconfig', '.npmrc', '.gitattributes', '.github/workflows/main.yml', '.npmignore', 'LICENSE', 'license', 'pnpm-lock.yaml'}
for row in git('ls-tree', '-r', '-z', fixture_head).rstrip(b'\0').split(b'\0'):
    descriptor, raw_path = row.split(b'\t', 1)
    mode, kind, oid = descriptor.decode().split()
    name = raw_path.decode()
    item = fixture / name
    data = item.read_bytes()
    assert kind == 'blob' and mode == '100644' and item == item.resolve() and item.is_file()
    assert len(data) <= 1024 * 1024 and hashlib.sha1(f'blob {len(data)}\0'.encode() + data).hexdigest() == oid
    inventory.append(str(item))
    if name in opaque or name.endswith('.jpg'):
        inventory_only[str(item)] = digest(data)
    elif name.endswith('.ts'):
        files.append({'absPath': str(item), 'relPath': name, 'content': data.decode()})
    else:
        fixture_reads[str(item)] = data.decode()
config = fixture / '.semctx/config.json'
config_bytes = config.read_bytes()
assert config_bytes == (checkout / 'packages/core/src/config-defaults-v1.json').read_bytes() and config == config.resolve()
inventory.append(str(config))
fixture_reads[str(config)] = config_bytes.decode()
capture = {
    'root': root, 'config': {'repositoryRoot': root}, 'sdk': '/__semctx_sdk/typescript/lib', 'files': files,
    'fixtureReads': fixture_reads, 'libraries': json.loads((frozen / 'sdk.json').read_bytes()),
    'opaqueDirectories': [str(fixture / '.git')], 'capturedAt': timestamp,
    'repositoryInventory': inventory, 'inventoryOnly': inventory_only, 'bareObservationWitness': True,
    'retainedDependencyInventory': {'files': sorted(metadata['files']), 'dirs': metadata['directories']},
}
def observation_request(capture_input, overlay_input):
    return json.dumps({'capture': capture_input, 'overlay': overlay_input}, ensure_ascii=False, separators=(',', ':')).encode()


def observe(name, overlay_input, expected, retain=True, probe_wasm=False, member=binary, capture_input=capture,
            mode=None, ledger_pin=overlay_pin):
    request = b'' if probe_wasm else observation_request(capture_input, overlay_input)
    assert len(request) <= 17 * 1024 * 1024
    assert stat.S_ISREG(member.lstat().st_mode)
    container = 'semctx-v158-replay-' + uuid.uuid4().hex
    argv = ['docker', 'run', '--name', container, '--rm', '--pull=never', '-i', f'--platform={platform}',
            '--network=none', '--read-only', '--memory=1536m', '--memory-swap=1536m',
            '--mount', f'type=bind,src={member},dst=/v8-overlay,readonly',
            '--mount', f'type=bind,src={frozen},dst=/frozen,readonly', image,
            'sh', '-ec', 'test ! -e "$1"; test "$(getconf GNU_LIBC_VERSION)" = "glibc 2.17"; '
            'printf "%s  /v8-overlay\\n" "$4" | sha256sum --check --status || '
            '{ echo "worker package member digest mismatch" >&2; exit 65; }; '
            'if test "$3" = wasm; then exec env -i PATH= LC_ALL=C TZ=UTC /v8-overlay --probe-wasm; fi; '
            'root=$1; pin=$2; shift 4; exec env -i PATH= LC_ALL=C TZ=UTC /v8-overlay "$pin" "$root" /frozen "$@"',
            'sh', root, ledger_pin, 'wasm' if probe_wasm else 'overlay', binary_sha,
            *([mode or '--publication-dto'] if publication else [])]
    result = stage(name, argv, stdin=request, expected=expected, retain=retain, container=container)
    if held_proof and name == 'native':
        (evidence / 'held-request.sha256').write_text(digest(request) + '\n')
    return result

altered = json.loads(overlay_stage.stdout)
key = 'node_modules/@sindresorhus/tsconfig/tsconfig.json'
original = altered['contents'][key]
altered['contents'][key] = ('#' if original[0] != '#' else '*') + original[1:]
invalid, _ = observe('altered-content', altered, 1)
assert invalid.stdout == b'' and b'wrong dependency content' in invalid.stderr
del altered
altered_sdk = dict(capture['libraries'])
library = next(iter(altered_sdk))
altered_sdk[library] += '\n'
invalid_sdk, _ = observe('altered-sdk', overlay, 1, capture_input={**capture, 'libraries': altered_sdk})
assert invalid_sdk.stdout == b'' and b'wrong SDK in capture' in invalid_sdk.stderr
del altered_sdk
wasm, _ = observe('wasm-policy', None, 0, probe_wasm=True)
assert wasm.stderr == b''
assert json.loads(wasm.stdout) == {'compileBeforePolicy': True, 'compileDeniedByPolicy': True, 'wasmGlobalAbsent': True}

if physical_proof:
    assert repository_snapshot() == before
    stage('materialize', [sys.executable, probe / 'overlay.py', '--materialize', fixture])
    assert repository_snapshot(physical=True) == before
    assert not git('status', '--porcelain=v1', '--untracked-files=all')

if held_proof:
    assert publication
    from held_overlay import retain
    with retain(capture, overlay, probe, physical=physical_proof) as (revalidate, dependency):
        if physical_proof:
            unexpected = fixture / 'node_modules/.unexpected-directory'
            unexpected.mkdir()
            try:
                revalidate()
            except ValueError as error:
                assert str(error) == 'unexpected dependency member: node_modules/.unexpected-directory'
            else:
                raise AssertionError('unlisted dependency directory admitted')
            finally:
                unexpected.rmdir()
            revalidate()
            database = fixture / '.semctx/semctx.db'
            assert not database.exists()
            stock_index, _ = stage(
                'stock-index', [bun, '--no-install', checkout / 'apps/cli/src/index.ts', 'index', '--json',
                                *(['--record'] if record_proof else [])],
                cwd=fixture, env={**git_env, 'BUN_RUNTIME_TRANSPILER_CACHE_PATH': '0'},
            )
            assert database.is_file()
            expected = {'.semctx/config.json', '.semctx/semctx.db'}
            if record_proof:
                state = database.parent / 'verification-state.json'
                stock_record = {
                    'verification': json.loads(stock_index.stdout)['verification'],
                    'state': json.loads(state.read_bytes()),
                }
                (evidence / 'stock-verification.json').write_text(json.dumps(stock_record) + '\n')
                (evidence / 'stock-v3.json').write_bytes(state.read_bytes())
                expected.add('.semctx/verification-state.json')
            assert {path.relative_to(fixture).as_posix() for path in database.parent.iterdir()} == expected
            if record_proof:
                state.unlink()
            result = sqlite_observation(database)
            stock_seal = json.loads(stock_index.stdout)['freshnessSeal']
            assert len(result['tables']['meta']) == 10
            (evidence / 'stock-sqlite.json').write_text(json.dumps(result) + '\n')
            database.unlink()
            assert repository_snapshot(physical=True) == before
            revalidate()
        altered_member = evidence / 'altered-v8-overlay'
        shutil.copyfile(binary, altered_member)
        try:
            with altered_member.open('ab') as stream:
                stream.write(b'\0')
            altered_member.chmod(0o555)
            rejected, _ = observe('altered-worker-member', overlay, 65, member=altered_member)
            assert rejected.stdout == b'' and rejected.stderr == b'worker package member digest mismatch\n'
            revalidate()
        finally:
            altered_member.unlink()
        native, native_wall = observe('native', overlay, 0)
        revalidate()
        if physical_proof:
            candidate, claim_verdict = publication_observation(native, reference)
            rows = candidate['rows']
            assert [
                len(rows['graph']['nodes']), len(rows['graph']['edges']), len(rows['evidence']), len(rows['claims'])
            ] == [len(result['tables'][table]) for table in ('nodes', 'edges', 'evidence', 'claims')]
            require_publication_claims(candidate)
            if arm64_test_protocol:
                revalidate()
                mode = '--flat-test-coverage-diagnostic'
                flat_metadata = {key: metadata[key] for key in ('directories', 'files')}
                flat_ledger = json.dumps(flat_metadata, sort_keys=True, separators=(',', ':'))
                flat_overlay = {**overlay, 'metadata': flat_ledger}
                flat_ledger_pin = digest(flat_ledger.encode())
                proved, proof_seconds = observe('arm64-flat-test-protocol', flat_overlay, 0, mode=mode,
                                               ledger_pin=flat_ledger_pin)
                revalidate()
                assert proved.stdout == native.stdout
                trace = json.loads(proved.stderr)
                assert trace['engine'] == json.loads(native.stderr)['engine'] and trace['wasmGlobalAbsent'] is True
                primary = trace['flatFilesystemProbeObservation']
                proof = trace['flatTestCoverageProof']
                binding = {
                    'requestSha256': digest(observation_request(capture, flat_overlay)),
                    'stdoutSha256': digest(proved.stdout),
                    'ledgerSha256': flat_ledger_pin,
                }
                for key, value in binding.items():
                    assert primary[key] == proof[key] == value
                assert trace['reads'] == expected_reads
                require_protocol_probes(primary['calls'], trace['reads'], flat_metadata, overlay['contents'])
                require_protocol_probes(proof['calls'], proof['reads'], flat_metadata, overlay['contents'])
                assert proof['proofModuleSha256'] == proof_pin
                assert proof['verdict'] == 'direct-types-with-zero-test-coverage'
                assert proof['configurations'] == {
                    name: digest(capture['fixtureReads'][f'{root}/{name}'].encode())
                    for name in ('tsconfig.json', 'test/tsconfig.json')
                }
                assert {
                    'node_modules/@sindresorhus/tsconfig/package.json',
                    'node_modules/@sindresorhus/tsconfig/tsconfig.json',
                } <= set(proof['reads'])
                original, = [file for file in capture['files'] if file['relPath'] == 'test/array-at.ts']
                assert original['content'].count('../source/index.js') == 1
                altered = {**original, 'content': original['content'].replace('../source/index.js', '../source/array-at.js')}
                altered_capture = {**capture, 'files': [altered if file is original else file for file in capture['files']]}
                negative, _ = observe('arm64-flat-test-protocol-direct-import', flat_overlay, 1, mode=mode,
                                      capture_input=altered_capture, ledger_pin=flat_ledger_pin)
                assert not negative.stdout and b'retained TypeScript test coverage proof refused' in negative.stderr
                wrong_pin, _ = observe('arm64-flat-test-protocol-wrong-ledger', flat_overlay, 1, mode=mode,
                                       ledger_pin=overlay_pin)
                assert flat_ledger_pin != overlay_pin
                assert not wrong_pin.stdout and b'wrong archive metadata hash' in wrong_pin.stderr
                revalidate()
                assert repository_snapshot(physical=True) == before
                protocol_receipt = {
                    **binding, 'proofModuleSha256': proof_pin, 'workerSha256': binary_sha,
                    'physicallyRetainedArchiveLedgerSha256': overlay_pin,
                    'primaryCalls': len(primary['calls']), 'primaryReads': len(trace['reads']),
                    'proofCalls': len(proof['calls']), 'proofReads': len(proof['reads']),
                    'directImportRefused': True, 'wrongLedgerRefused': True,
                    'sameRootPhysicallyRetained': True, 'wallSeconds': proof_seconds,
                }
            stable_stage = shadow_sqlite(native.stdout, result, stock_seal, revalidate, dependency,
                                         replace_dependency=False)
            with retained_arm64_test_proof(reference, dependency) as rust_proof_receipt:
                rejected_stage = shadow_sqlite(native.stdout, result, stock_seal, revalidate, dependency,
                                               replace_dependency=True)
            assert stable_stage == rejected_stage
        else:
            original = dependency.read_bytes()
            previous = dependency.stat().st_ino
            replacement = dependency.with_suffix('.replacement')
            with replacement.open('xb') as file:
                file.write(original)
            replacement.replace(dependency)
            assert dependency.read_bytes() == original and dependency.stat().st_ino != previous
            try:
                revalidate()
            except ValueError as error:
                assert str(error) == f'late retained input: {dependency}'
            else:
                raise AssertionError('late dependency replacement admitted')
else:
    native, native_wall = observe('native', overlay, 0)
assert repository_snapshot(physical=physical_proof) == before
if physical_proof:
    assert not git('status', '--porcelain=v1', '--untracked-files=all')
if not publication:
    assert native.stdout == reference.stdout
native_trace = json.loads(native.stderr)
assert native_trace['engine'] == '15.8.62.23-rusty'
assert native_trace['reads'] == expected_reads
assert native_trace['wasmGlobalAbsent'] is True
if publication and not physical_proof:
    candidate, claim_verdict = publication_observation(native, reference)
    require_publication_claims(candidate)
    assert repository_snapshot(physical=physical_proof) == before
receipt = {'platform': platform_name, 'engine': native_trace['engine'], 'compiler': '5.9.3',
           'fixtureHead': fixture_head, 'readPaths': len(expected_reads), 'stdoutSha256': digest(native.stdout),
           'wasmGlobalAbsent': native_trace['wasmGlobalAbsent'],
           'analyzerSha256': pins['analyzer.js'], 'overlaySha256': overlay_pin,
           'nativeSeconds': native_wall, 'referenceSeconds': reference_wall}
if publication:
    rows = candidate['rows']
    receipt['publicationDto'] = {
        'bunStdoutSha256': digest(reference.stdout), 'claimVerdict': claim_verdict,
        'nodes': len(rows['graph']['nodes']), 'edges': len(rows['graph']['edges']),
        'evidence': len(rows['evidence']), 'claims': len(rows['claims']),
        'references': len(candidate['references']['references']),
        'workspaceDiagnostics': len(candidate['snapshot']['workspace']['diagnostics']),
    }
if held_proof:
    receipt['heldCapture'] = {
        'workerMemberSha256': binary_sha, 'modifiedWorkerRefusedBeforeExec': True,
        'requestSha256': (evidence / 'held-request.sha256').read_text().strip(),
        'readableDependencies': len(overlay['contents']), 'sameByteReplacementRefused': True,
    }
if physical_proof:
    receipt['physicalCapture'] = {'stockSqliteSha256': digest((evidence / 'stock-sqlite.json').read_bytes()),
                                  'dependencyFiles': len(metadata['files']), 'fixture': root,
                                  'privateSqliteSha256': stable_stage, 'latePublicationRefused': True}
if arm64_test_protocol:
    receipt['arm64FlatTestWorkerProtocol'] = protocol_receipt
    if rust_proof_receipt:
        receipt['arm64RetainedFlatTestProof'] = rust_proof_receipt
(evidence / 'receipt.json').write_text(json.dumps(receipt, indent=2) + '\n')
print(json.dumps(receipt))
