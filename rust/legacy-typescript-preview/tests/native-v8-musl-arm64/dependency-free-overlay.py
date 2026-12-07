from contextlib import closing
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import sqlite3
import subprocess
import sys

assert len(sys.argv) in (9, 10)
fixture_profile = sys.argv.pop() if len(sys.argv) == 10 else 'zod'
installed_stock_only = fixture_profile in ('sort-installed-stock', 'hello-installed-stock', 'ts-extras-installed-stock')
if installed_stock_only:
    fixture_profile = fixture_profile.removesuffix('-installed-stock')
checkout, frozen, binary, target, fixture, evidence = [Path(arg).resolve(strict=True) for arg in sys.argv[1:-2]]
image, binary_sha = sys.argv[-2:]
fixture_head, fixture_tree, expected_counts, expected_claim_verdict = {
    'zod': ('bc85638ef017bd7561b2b6332c54492cace2d69e', 'cc36f7adb538b06b1eea12deccc77ed7eddeace6',
            {'nodes': 151, 'edges': 425, 'claims': 42, 'evidence': 681}, 'refused'),
    'sort': ('03eb2100fc59b8f6e57c7e8f205a19a0634a3708', '0d6294653ea793f5d1e047f56ed0e62ded0e80a5',
             {'nodes': 6, 'edges': 6, 'claims': 1, 'evidence': 9}, 'direct-types'),
    'ts-extras': ('3ad702542b620506aef816470dda55973d222e3d', '1d429160f9c58b1244eb61dad794358ce83c7c51',
                  {'nodes': 578, 'edges': 853, 'claims': 24, 'evidence': 2656}, 'direct-types'),
    'hello': ('e791ea71aa83e92ab77ee8aac03a2bf61adfc69b', '02c1746dd11e541e5de8089654cd2f00a0cd08e3',
              {'nodes': 3, 'edges': 2, 'claims': 0, 'evidence': 2}, 'claimless'),
}[fixture_profile]
ledger_pin = '08f63901379a060ac37780e468dedcedeafef491f59d18f713fab40dc950ca82'
config_pin = ('735ece47fb45dc0dacebe175dd241afc53dad702c2532feed5adf0cf998a214d' if fixture_profile == 'zod'
              else hashlib.sha256((checkout / 'packages/core/src/config-defaults-v1.json').read_bytes()).hexdigest())
git_env = {name: value for name, value in os.environ.items() if not name.startswith('GIT_')}
git_env.update(GIT_OPTIONAL_LOCKS='0', GIT_CONFIG_GLOBAL='/dev/null', GIT_CONFIG_NOSYSTEM='1')
workspace = fixture / '.semctx'
database = workspace / 'semctx.db'
state = workspace / 'verification-state.json'
request_file = evidence / 'request.json'

def digest(raw):
    return hashlib.sha256(raw).hexdigest()

def stage(name, argv, *, expected=0, stdin=None, env=git_env, diagnostic=None):
    result = subprocess.run(argv, cwd=fixture, env=env, input=stdin, capture_output=True, timeout=90)
    for suffix, data in [('stdout', result.stdout), ('stderr', result.stderr), ('exit', f'{result.returncode}\n'.encode())]:
        (evidence / f'{name}.{suffix}').write_bytes(data)
    if expected is not None:
        assert result.returncode == expected, (name, result.returncode)
    if diagnostic:
        assert result.returncode != 0 and not result.stdout and diagnostic in result.stderr, name
    return result

def git(*args):
    return subprocess.check_output(['git', *args], cwd=fixture, env=git_env, timeout=30)

def pristine():
    dependencies = fixture / 'node_modules'
    if installed_stock_only:
        assert dependencies.is_dir() and not dependencies.is_symlink()
    else:
        assert not dependencies.exists()
    assert {file.name for file in workspace.iterdir()} == {'config.json'}
    assert digest((workspace / 'config.json').read_bytes()) == config_pin
    assert git('rev-parse', 'HEAD').decode().strip() == fixture_head
    assert git('rev-parse', 'HEAD^{tree}').decode().strip() == fixture_tree
    assert not git('status', '--porcelain=v1', '-z', '--untracked-files=all')

def observe(name, payload, diagnostic=None, pin=ledger_pin, mode="--publication-dto"):
    if sys.platform == 'darwin':
        launcher = Path(image).resolve(strict=True)
        return stage(name, [launcher, binary, binary_sha, pin, fixture, frozen, mode],
                     stdin=payload, expected=None if diagnostic else 0, diagnostic=diagnostic)
    return stage(name, [
        'docker', 'run', '--rm', '--pull=never', '-i', '--platform=linux/arm64', '--network=none',
        '--read-only', '--memory=1536m', '--memory-swap=1536m',
        '--mount', f'type=bind,src={binary},dst=/v8-overlay,readonly',
        '--mount', f'type=bind,src={frozen},dst=/frozen,readonly', image, 'sh', '-ec',
        'test ! -e "$1"; test "$(getconf GNU_LIBC_VERSION)" = "glibc 2.17"; '
        'printf "%s  /v8-overlay\n" "$3" | sha256sum --check --status; '
        'exec env -i PATH= LC_ALL=C TZ=UTC /v8-overlay "$2" "$1" /frozen "$4"',
        'sh', str(fixture), pin, binary_sha, mode,
    ], stdin=payload, expected=None if diagnostic else 0, diagnostic=diagnostic)

def compare_rows(db, candidate):
    table_rows = {**candidate['rows']['graph'], 'claims': candidate['rows']['claims'], 'evidence': candidate['rows']['evidence']}
    counts = expected_counts
    for table, actual in table_rows.items():
        expected = [dict(row) for row in db.execute(f'SELECT * FROM {table} ORDER BY id')]
        assert len(expected) == len(actual) == counts[table]
        actual_by_id = {row['id']: row for row in actual}
        assert set(actual_by_id) == {row['id'] for row in expected}
        for row in expected:
            stored = actual_by_id[row['id']]
            fields = {}
            for column, value in row.items():
                key = {'from_id': 'from', 'to_id': 'to'}.get(column, re.sub(r'_([a-z])', lambda match: match[1].upper(), column))
                if column in {'tags', 'metadata', 'subject_node_ids', 'evidence_ids'} or (column == 'evidence' and table in {'nodes', 'edges'}):
                    value = json.loads(value)
                if value is not None:
                    fields[key] = value
            assert fields == stored, (table, row['id'])
    assert not db.execute('SELECT id FROM task_frames LIMIT 1').fetchone()
    assert not db.execute('SELECT id FROM context_packs LIMIT 1').fetchone()
    return counts

pristine()
stage('bun-version', ['bun', '--version'])
assert (evidence / 'bun-version.stdout').read_bytes() == b'1.4.3\n'
stock = stage('stock-index', ['bun', '--no-install', checkout / 'apps/cli/src/index.ts', 'index', '--record', '--json', '--workers', '1'],
              env={**git_env, 'BUN_RUNTIME_TRANSPILER_CACHE_PATH': '0'})
assert stock.stderr == b''
report = json.loads(stock.stdout)
baseline = json.loads(state.read_bytes())
seal = report['freshnessSeal']
at = seal['indexedAt']
assert report['verification']['report']['verdict'] == baseline['verdict'] == 'PASS'
if installed_stock_only:
    assert (report['claims'] == 0) == (expected_claim_verdict == 'claimless')
    if fixture_profile == 'ts-extras':
        assert all(report[field] == count for field, count in expected_counts.items())
assert baseline['headCommit'] == fixture_head and baseline['recordedAt'] == at
assert {file.name for file in workspace.iterdir()} == {'config.json', 'semctx.db', 'verification-state.json'}
(evidence / 'stock-v3.json').write_bytes(state.read_bytes())
state.unlink()
shutil.move(database, evidence / 'stock.db')
pristine()
if installed_stock_only:
    (evidence / 'receipt.json').write_text(json.dumps({
        'fixtureHead': fixture_head, 'fixtureTree': fixture_tree, 'stockVerdict': baseline['verdict'],
        'capturedAt': at, 'stockInstalledDependencies': True,
    }) + '\n')
    sys.exit(0)
stage('retained-capture', [
    'cargo', 'test', '--offline', '--locked', '--manifest-path', checkout / 'rust/legacy-typescript-preview/Cargo.toml',
    '--target-dir', target, '--features', 'v8-overlay-shadow-witness', '--test',
    'dependency-free-v8-capture' if fixture_profile == 'zod' else 'closed-workspace-v8-capture',
    '--', '--ignored', *([] if fixture_profile == 'zod' else ['writes_closed_workspace_request']),
], env={**git_env, 'SEMCTX_LEGACY_TS_BUILD_INPUT': str(frozen), 'SEMCTX_ZOD_CHECKOUT': str(fixture),
        'SEMCTX_ZOD_TIMESTAMP': at, 'SEMCTX_ZOD_REQUEST': str(request_file)})
pristine()
request = request_file.read_bytes()
for changed in ('contents', 'inventory'):
    altered = json.loads(request)
    if changed == 'contents':
        altered['overlay']['contents'] = {'node_modules/unexpected/package.json': '{}'}
    else:
        altered['capture']['retainedDependencyInventory']['dirs'] = ['node_modules']
    observe(f'worker-refuses-{changed}', json.dumps(altered).encode(), b'unexpected dependency-free compiler inventory')
observe('worker-refuses-wrong-ledger', request, b'wrong archive metadata hash', pin='0' * 64)
if sys.platform == 'darwin':
    observe('worker-refuses-staged-replacement', request, b'staged Mach-O identity changed before spawn',
            mode='--replace-staged')
    stage('worker-refuses-wrong-digest', [image, binary, '0' * 64, ledger_pin, fixture, frozen, '--publication-dto'],
          stdin=request, expected=None, diagnostic=b'Mach-O package member digest mismatch')
native = observe('worker', request)
trace = json.loads(native.stderr)
assert trace['engine'] == '15.8.62.23-rusty' and trace['wasmGlobalAbsent'] is True and trace['reads'] == []
assert 'dependencyFreeClaimShadow' not in trace
if fixture_profile == 'zod':
    shadow = observe('claims-shadow', request, mode='--dependency-free-claim-shadow')
    assert shadow.stdout == native.stdout
    shadow_trace = json.loads(shadow.stderr)
    assert shadow_trace['engine'] == trace['engine'] and shadow_trace['wasmGlobalAbsent'] is True and shadow_trace['reads'] == []
    claim_receipt = shadow_trace['dependencyFreeClaimShadow']
    proof_pin = (Path(__file__).parent / 'driver/dependency-free-claim-proof.sha256').read_text().strip()
    assert claim_receipt == {
        'requestSha256': digest(request),
        'stdoutSha256': digest(native.stdout),
        'proofModuleSha256': proof_pin,
        'partition': {'contractClaims': 20, 'behaviorClaims': 22, 'reciprocalPairs': 38},
    }
    (evidence / 'claims-shadow.receipt.json').write_text(json.dumps(claim_receipt, sort_keys=True) + '\n')
observation = json.loads(native.stdout)
assert observation['claimVerdict'] == expected_claim_verdict
assert observation['repositoryGraphHash'] == seal['repositoryGraphHash']
assert observation['analysisInputHash'] == seal['analysisInputHash']
with closing(sqlite3.connect((evidence / 'stock.db').as_uri() + '?mode=ro&immutable=1', uri=True)) as stock_db:
    stock_db.row_factory = sqlite3.Row
    counts = compare_rows(stock_db, observation)
    meta = dict(stock_db.execute('SELECT key,value FROM meta'))
    assert len(meta) == 10 and meta['indexed_at'] == at
    assert meta['indexed_commit'] == fixture_head
    assert meta['indexed_repository_graph_hash'] == observation['repositoryGraphHash']
    assert json.loads(meta['plane_a_index_snapshot_v1']) == observation['snapshot']
    assert json.loads(meta['plane_a_unresolved_reference_index_v1']) == observation['references']

pristine()
receipt = {'fixtureHead': fixture_head, 'fixtureTree': fixture_tree, 'workerSha256': binary_sha,
           'ledgerSha256': ledger_pin, 'requestSha256': digest(request), 'dependencyReads': 0,
           'counts': counts, 'stockVerdict': 'PASS', 'capturedAt': at,
           **({'nativeClaimAdmission': expected_claim_verdict} if fixture_profile == 'zod'
              else {'observedClaimVerdict': expected_claim_verdict, 'publication': False})}
(evidence / 'receipt.json').write_text(json.dumps(receipt, sort_keys=True) + '\n')
