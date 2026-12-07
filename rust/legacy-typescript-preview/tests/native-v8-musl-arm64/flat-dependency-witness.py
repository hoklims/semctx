import copy
import hashlib
import json
import os
import platform
from pathlib import Path
import subprocess
import sys

checkout, fixture, frozen, worker, observer, archive_ledger, evidence = [
    Path(value).resolve(strict=True) for value in sys.argv[1:8]
]
linux_x64 = sys.platform == 'linux' and platform.machine() == 'x86_64'
assert linux_x64 or (sys.platform == 'darwin' and platform.machine() == 'arm64')
assert len(sys.argv) == (9 if linux_x64 else 8)
evidence = evidence / 'flat-dependency'
evidence.mkdir()
source_dir = Path(__file__).resolve().parent
env = {name: value for name, value in os.environ.items() if not name.startswith('GIT_')}
env.update(GIT_OPTIONAL_LOCKS='0', GIT_CONFIG_GLOBAL='/dev/null', GIT_CONFIG_NOSYSTEM='1')
digest = lambda data: hashlib.sha256(data).hexdigest()


def run(name, argv, request=None, expected=0, environment=env):
    child = subprocess.run(argv, cwd=fixture, env=environment, input=request,
                           capture_output=True, timeout=90)
    (evidence / f'{name}.stdout').write_bytes(child.stdout)
    (evidence / f'{name}.stderr').write_bytes(child.stderr)
    (evidence / f'{name}.exit').write_text(f'{child.returncode}\n')
    assert child.returncode == expected, (name, child.stderr)
    return child


def git(*args):
    return subprocess.check_output(['git', *args], cwd=fixture, env=env, timeout=30)


assert git('rev-parse', 'HEAD').strip() == b'3ad702542b620506aef816470dda55973d222e3d'
assert not git('status', '--porcelain', '--untracked-files=all')
opaque = {'.editorconfig', '.npmrc', '.gitattributes', '.github/workflows/main.yml',
          '.npmignore', 'LICENSE', 'license', 'pnpm-lock.yaml'}
files, fixture_reads, inventory_only, inventory = [], {}, {}, []
for row in git('ls-tree', '-r', '-z', 'HEAD').rstrip(b'\0').split(b'\0'):
    descriptor, raw_path = row.split(b'\t', 1)
    mode, kind, oid = descriptor.decode().split()
    name = raw_path.decode()
    item = fixture / name
    data = item.read_bytes()
    assert mode == '100644' and kind == 'blob' and item == item.resolve() and item.is_file()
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
git_index = (fixture / '.git/index').read_bytes()
assert (checkout / 'packages/core/src/config-defaults-v1.json').read_bytes() == config_bytes
inventory.append(str(config))
fixture_reads[str(config)] = config_bytes.decode()
projection = {
    'root': str(fixture), 'config': {'repositoryRoot': str(fixture)}, 'sdk': '/__semctx_sdk/typescript/lib',
    'files': files, 'fixtureReads': fixture_reads, 'libraries': json.loads((frozen / 'sdk.json').read_bytes()),
    'opaqueDirectories': [str(fixture / '.git')], 'capturedAt': '2026-12-03T14:51:28.238Z',
    'repositoryInventory': inventory, 'inventoryOnly': inventory_only, 'bareObservationWitness': True,
}
source = evidence / 'source.json'
source.write_text(json.dumps(projection, separators=(',', ':')))
stock_trace = evidence / 'bun-probes.json'
stock = run('bun', ['bun', '--no-install', source_dir / 'flat-dependency-reference.ts'],
            environment=dict(env, SEMCTX_TRACE_FILE=str(stock_trace), BUN_RUNTIME_TRANSPILER_CACHE_PATH='0'))
assert not stock.stderr
actual = evidence / 'native'
sha = digest(worker.read_bytes())
observer_args = [observer]
platform_proof = {}
if linux_x64:
    assert sha == sys.argv[8] and worker.stat().st_size <= 64 * 1024 * 1024
    elf = run('worker-elf', ['readelf', '-h', '-l', '-d', '-V', worker])
    assert b'Advanced Micro Devices X86-64' in elf.stdout
    assert not any(token in elf.stdout for token in (b'INTERP', b'(NEEDED)', b'GLIBC_'))
    identity = [str(worker.stat().st_size), sha]
    foreign = evidence / 'wrong-worker'
    wrong_sha = ('1' if sha.startswith('0') else '0') + sha[1:]
    rejected = run('memfd-wrong-worker', [
        observer, fixture, worker, identity[0], wrong_sha, frozen, source, foreign,
    ], expected=1)
    assert not rejected.stdout and not foreign.exists() and b'V8 package member digest mismatch' in rejected.stderr
    platform_proof = {'sealedMemfdLauncher': True}
else:
    details = subprocess.run(['codesign', '-d', '--verbose=4', worker], capture_output=True, check=True)
    cdhash = next(line.split('=', 1)[1] for line in details.stderr.decode().splitlines() if line.startswith('CDHash='))
    observer_args.append('--observe')
    identity = [str(worker.stat().st_size), sha, cdhash]
    platform_proof = {'workerCDHash': cdhash}
run('native', [*observer_args, fixture, worker, *identity, frozen, source, actual])
request = (actual / 'request.json').read_bytes()
stdout = (actual / 'worker.stdout').read_bytes()
stderr = (actual / 'worker.stderr').read_bytes()
trace = json.loads(stderr)
observed = json.loads(stdout)
reference = json.loads(stock.stdout)
for key in ('rows', 'snapshot', 'references', 'repositoryGraphHash', 'analysisInputHash', 'toolVersion'):
    assert observed[key] == reference[key], key
probes = trace['flatFilesystemProbeObservation']
expected = json.loads(stock_trace.read_bytes())
assert expected['version'] == '5.9.3'
norm = lambda values: set(map(tuple, values))
assert len(probes['calls']) == len(expected['operations']) == 2135
assert norm(probes['calls']) == norm(expected['operations'])
assert len(trace['reads']) == 463
request_value = json.loads(request)
metadata = request_value['overlay']['metadata']
inventory = json.loads(metadata)
expected_ledger = json.loads(archive_ledger.read_bytes())
assert all(inventory[key] == expected_ledger[key] for key in ('files', 'directories'))
pin = digest(metadata.encode())
assert probes['requestSha256'] == digest(request) and probes['stdoutSha256'] == digest(stdout)
assert probes['ledgerSha256'] == pin
private_env = {'PATH': '', 'LC_ALL': 'C', 'TZ': 'UTC'}
argv = [worker, pin, fixture, frozen, '--flat-dependency-diagnostic']
omitted = copy.deepcopy(request_value)
del omitted['overlay']['contents']['node_modules/@sindresorhus/tsconfig/tsconfig.json']
reject = run('omitted-dependency', argv, json.dumps(omitted).encode(), 1, private_env)
assert not reject.stdout and b'unbound flat dependency ledger' in reject.stderr
reject = run('wrong-ledger', [worker, '0' * 64, *argv[2:]], request, 1, private_env)
assert not reject.stdout and b'wrong archive metadata hash' in reject.stderr
assert sorted(path.name for path in config.parent.iterdir()) == ['config.json']
assert (fixture / '.git/index').read_bytes() == git_index and config.read_bytes() == config_bytes
assert not git('status', '--porcelain', '--untracked-files=all')
(evidence / 'receipt.json').write_text(json.dumps({
    'workerSha256': sha, **platform_proof, 'requestSha256': digest(request),
    'stdoutSha256': digest(stdout), 'rawTraceSha256': digest(stderr),
    'ledgerSha256': pin, 'externalProbesMatched': 2135, 'externalReadsMatched': 463,
    'completePlaneAAndRowsMatched': True, 'workspaceUnchanged': True,
}) + '\n')
