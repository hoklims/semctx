from pathlib import Path
import hashlib
import json
import os
import shutil
import stat
import subprocess
import sys
import time
import uuid

checkout, frozen, fixture, compiler, probe, assets, binary, evidence = [Path(arg).resolve(strict=True) for arg in sys.argv[1:-2]]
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

def repository_snapshot():
    entries = {}
    pending = [fixture]
    observed_bytes = 0
    while pending:
        path = pending.pop()
        assert len(entries) < 4096
        mode = path.lstat().st_mode
        if stat.S_ISDIR(mode):
            pending.extend(path.iterdir())
            value = None
        else:
            assert stat.S_ISREG(mode), path
            observed_bytes += path.stat().st_size
            assert observed_bytes <= 16 * 1024 * 1024
            value = digest(path.read_bytes())
        entries[path.relative_to(fixture).as_posix()] = (mode, value)
    return entries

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

publication = os.environ.get('SEMCTX_MUSL_TS_PUBLICATION_DTO') == '1'
held_proof = os.environ.get('SEMCTX_MUSL_TS_HELD_CAPTURE') == '1'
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
def observe(name, overlay_input, expected, retain=True, probe_wasm=False, member=binary):
    request = b'' if probe_wasm else json.dumps({'capture': capture, 'overlay': overlay_input}, ensure_ascii=False, separators=(',', ':')).encode()
    assert len(request) <= 17 * 1024 * 1024
    assert stat.S_ISREG(member.lstat().st_mode)
    container = 'semctx-v158-replay-' + uuid.uuid4().hex
    argv = ['docker', 'run', '--name', container, '--rm', '--pull=never', '-i', '--platform=linux/arm64',
            '--network=none', '--read-only', '--memory=1536m', '--memory-swap=1536m',
            '--mount', f'type=bind,src={member},dst=/v8-overlay,readonly',
            '--mount', f'type=bind,src={assets},dst=/assets,readonly',
            '--mount', f'type=bind,src={frozen},dst=/frozen,readonly', image,
            'sh', '-ec', 'test ! -e "$1"; test "$(getconf GNU_LIBC_VERSION)" = "glibc 2.17"; '
            'printf "%s  /v8-overlay\\n" "$4" | sha256sum --check --status || '
            '{ echo "worker package member digest mismatch" >&2; exit 65; }; '
            'if test "$3" = wasm; then exec env -i PATH= LC_ALL=C TZ=UTC /v8-overlay --probe-wasm; fi; '
            'root=$1; pin=$2; shift 4; exec env -i PATH= LC_ALL=C TZ=UTC /v8-overlay /assets "$pin" "$root" /frozen "$@"',
            'sh', root, overlay_pin, 'wasm' if probe_wasm else 'overlay', binary_sha,
            *(['--publication-dto'] if publication else [])]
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
wasm, _ = observe('wasm-policy', None, 0, probe_wasm=True)
assert wasm.stderr == b''
assert json.loads(wasm.stdout) == {'compileBeforePolicy': True, 'compileDeniedByPolicy': True, 'wasmGlobalAbsent': True}

if held_proof:
    assert publication
    from held_overlay import retain
    with retain(capture, overlay, probe) as (revalidate, dependency):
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
assert repository_snapshot() == before
if publication:
    original = json.loads(reference.stdout)
    candidate = json.loads(native.stdout)
    claim_verdict = candidate.pop('claimVerdict')
    assert claim_verdict == 'direct-types'
    assert json.dumps(candidate, sort_keys=True) == json.dumps(original, sort_keys=True)
    rows = candidate['rows']
    assert set(rows) == {'graph', 'evidence', 'claims'}
    assert rows['graph']['nodes'] and rows['evidence']
else:
    assert native.stdout == reference.stdout
native_trace = json.loads(native.stderr)
assert native_trace['engine'] == '15.8.62.23-rusty'
assert native_trace['reads'] == expected_reads
assert native_trace['wasmGlobalAbsent'] is True
if publication:
    claim_input = json.dumps({'retained': capture['files'], 'observation': candidate}, separators=(',', ':')).encode()
    stage('publication-claims', [bun, '--no-install', Path(__file__).with_name('check-publication-claim-admission.ts')],
          cwd=checkout, stdin=claim_input)
    assert repository_snapshot() == before
receipt = {'platform': 'Linux ARM64 musl', 'engine': native_trace['engine'], 'compiler': '5.9.3',
           'fixtureHead': fixture_head, 'readPaths': len(expected_reads), 'stdoutSha256': digest(native.stdout),
           'wasmGlobalAbsent': native_trace['wasmGlobalAbsent'],
           'analyzerSha256': pins['analyzer.js'], 'overlaySha256': overlay_pin,
           'nativeSeconds': native_wall, 'referenceSeconds': reference_wall}
if publication:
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
(evidence / 'receipt.json').write_text(json.dumps(receipt, indent=2) + '\n')
print(json.dumps(receipt))
