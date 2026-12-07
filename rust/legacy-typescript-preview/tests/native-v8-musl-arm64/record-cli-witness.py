import argparse
from contextlib import closing, contextmanager
from datetime import datetime
import hashlib
import json
import os
import platform
from pathlib import Path
import re
import shutil
import shlex
import sqlite3
import stat
import subprocess
import sys
import tempfile

parser = argparse.ArgumentParser()
for name in ("bundle", "fixture", "reference", "evidence"):
    parser.add_argument(name, type=Path)
profiles = parser.add_mutually_exclusive_group()
profiles.add_argument("--dependency-free", action="store_true")
profiles.add_argument("--closed-claimless", action="store_true")
profiles.add_argument("--closed-direct-types", action="store_true")
profiles.add_argument("--closed-auto", choices=("claimless", "direct-types"))
parser.add_argument("--quickjs-precedence", action="store_true")
profiles.add_argument("--installed-zod", action="store_true")
profiles.add_argument("--flat-dependency", action="store_true")
parser.add_argument("--flat-ordinary", action="store_true")
parser.add_argument("--flat-test-coverage", action="store_true")
parser.add_argument("--flat-test-inherited", action="store_true")
parser.add_argument("--flat-test-ts-extras", action="store_true")
parser.add_argument("--flat-test-ordinary", action="store_true")
parser.add_argument("--flat-test-repeat", action="store_true")
parser.add_argument("--linux-x64-flat-verdict", choices=("claimless", "direct-types"))
parser.add_argument("--linux-arm64-flat-test-receipt", nargs=2, metavar=("RECEIPT", "SHA256"))
parser.add_argument("--linux-arm64-flat-ordinary-forward", action="store_true")
parser.add_argument("--claimful-refusal", action="store_true")
parser.add_argument("--darwin-suspended", action="store_true")
parser.add_argument("--installed-cli-alias", type=Path)
parser.add_argument("--installed-mcp-alias", type=Path)
launcher = parser.add_mutually_exclusive_group()
launcher.add_argument("--embedded-node", type=Path)
launcher.add_argument("--selector-node", type=Path)
launcher.add_argument("--omp-cache-cli", type=Path)
parser.add_argument("--recorded-reader-phase-test", type=Path)
parser.add_argument("--recorded-linux-flat-reader", action="store_true")
args = parser.parse_args()
assert not args.flat_test_repeat or (args.flat_test_ordinary and args.darwin_suspended)
dependency_free = args.dependency_free
closed_auto = args.closed_auto
assert not args.quickjs_precedence or closed_auto == "direct-types"
closed_claimless = args.closed_claimless or closed_auto == "claimless"
closed_direct_types = args.closed_direct_types or closed_auto == "direct-types"
closed_profile = closed_claimless or closed_direct_types
installed_zod = args.installed_zod
flat_dependency = args.flat_dependency
assert not args.flat_ordinary or flat_dependency
assert not args.flat_test_inherited or args.flat_test_coverage
assert not args.flat_test_ts_extras or (args.flat_test_coverage and not args.flat_test_inherited)
assert not args.recorded_reader_phase_test or (args.flat_test_ts_extras and args.darwin_suspended)
linux_flat = args.linux_x64_flat_verdict is not None
linux_flat_ordinary = (
    linux_flat and args.flat_test_ordinary and args.linux_x64_flat_verdict == 'direct-types'
    and (args.installed_cli_alias or args.omp_cache_cli) and args.recorded_linux_flat_reader
)
assert not args.flat_test_ordinary or (
    args.flat_test_ts_extras and (args.darwin_suspended or linux_flat_ordinary)
)
linux_arm_flat_test = args.linux_arm64_flat_test_receipt is not None
assert not args.linux_arm64_flat_ordinary_forward or linux_arm_flat_test
assert not linux_arm_flat_test or (
    not linux_flat and flat_dependency and args.flat_test_coverage and args.flat_test_ts_extras
    and args.installed_cli_alias and not args.darwin_suspended and not args.selector_node
    and not args.embedded_node and sys.platform == 'linux' and platform.machine() == 'aarch64'
)
assert not args.recorded_linux_flat_reader or (linux_flat and args.flat_test_ts_extras)
assert not args.installed_mcp_alias or (
    (args.recorded_linux_flat_reader or args.linux_arm64_flat_ordinary_forward) and args.installed_cli_alias
)
assert not linux_flat or (flat_dependency and not args.flat_ordinary and not args.darwin_suspended
                          and sys.platform == 'linux' and platform.machine() == 'x86_64')
assert not args.flat_test_coverage or (
    flat_dependency and not args.flat_ordinary
    and (args.darwin_suspended or linux_arm_flat_test
         or (args.flat_test_ts_extras and args.linux_x64_flat_verdict == "direct-types"))
)
assert not (installed_zod or closed_auto or flat_dependency) or args.darwin_suspended or linux_flat or linux_arm_flat_test
assert not args.claimful_refusal or closed_claimless
assert not args.darwin_suspended or (sys.platform == "darwin" and (closed_profile or installed_zod or flat_dependency))
assert not closed_profile or closed_auto or args.installed_cli_alias is None
closed_proof = 'closed-direct-types' if closed_direct_types else 'closed-claimless'
explicit_mode = ('--legacy-typescript-v8-flat-test-record-preview' if args.flat_test_coverage
                 else '--legacy-typescript-v8-flat-record-preview' if flat_dependency else '--legacy-typescript-v8-installed-zod-record-preview' if installed_zod else f'--legacy-typescript-v8-{closed_proof}-record-preview' if closed_profile
                 else '--legacy-typescript-v8-record-preview')
bundle, fixture, reference, evidence = [path.resolve(strict=True) for path in (args.bundle, args.fixture, args.reference, args.evidence)]
cli = args.installed_cli_alias or args.omp_cache_cli or bundle / "semctx"
if args.embedded_node:
    assert args.embedded_node.is_absolute() and args.embedded_node.is_file() and args.installed_cli_alias
    outer = bundle.parents[2]
    assert bundle == outer / "dist/native/darwin-arm64"
    assert cli.is_absolute() and cli.is_symlink() and cli.resolve(strict=True) == outer / "dist/index.js"
elif args.selector_node:
    darwin_selector = args.darwin_suspended and closed_auto == "claimless" and not args.quickjs_precedence
    linux_selector = linux_flat and args.flat_test_coverage and args.flat_test_ts_extras
    arm64_zod_selector = dependency_free and sys.platform == "linux" and platform.machine() == "aarch64"
    assert darwin_selector or linux_selector or arm64_zod_selector
    assert args.selector_node.is_absolute() and args.selector_node.is_file() and args.installed_cli_alias
    modules = bundle.parent
    if darwin_selector:
        machine = platform.machine()
        assert machine in ("arm64", "x86_64")
        platform_package = "semctx-native-preview-darwin-" + ("arm64" if machine == "arm64" else "x64")
        selector_entry = "semctx/dist/index.js"
    else:
        platform_package = "semctx-native-preview-linux-" + ("arm64" if arm64_zod_selector else "x64")
        selector_entry = "semctx-native-selector-preview/cli.mjs"
    assert modules.name == "node_modules" and bundle.name == platform_package
    launcher = modules / selector_entry
    assert launcher.is_file() and launcher.resolve(strict=True) == launcher
    assert cli == modules / ".bin/semctx" and cli.is_symlink() and cli.resolve(strict=True) == launcher
elif args.omp_cache_cli:
    assert not args.installed_cli_alias
    if linux_flat:
        assert args.flat_test_coverage and args.flat_test_ts_extras
        target = "linux-x64"
    else:
        assert dependency_free and sys.platform == "linux" and platform.machine() == "aarch64"
        target = "linux-arm64"
    assert cli.is_absolute() and cli == bundle / "semctx" and cli.is_file() and cli.resolve(strict=True) == cli
    assert bundle.parts[-5:] == ("native", target, "skills", "semctx-control", "scripts")
    cache = bundle.parents[4]
    assert cache.name.startswith("semctx-stable___semctx___") and cache.parent.parts[-4:] == (".omp", "plugins", "cache", "plugins")
elif args.installed_cli_alias:
    assert cli.is_absolute() and cli.is_symlink() and cli.resolve(strict=True) == bundle / "semctx"
launcher_node = args.embedded_node or args.selector_node
candidate = [launcher_node, cli] if launcher_node else [cli]
workspace = fixture / '.semctx'
database = workspace / 'semctx.db'
v3 = workspace / 'verification-state.json'
worker = bundle / 'libexec/v8-overlay'
git = Path(shutil.which('git')).resolve()
tools = evidence / 'git-only'
tools.mkdir()
(tools / 'git').symlink_to(git)
env = {'PATH': str(tools), 'LC_ALL': 'C', 'TZ': 'UTC', 'HOME': str(evidence)}
assert all(shutil.which(command, path=env['PATH']) is None for command in ('bun', 'node', 'semctx'))

def invoke(name, expected, *, ordinary=False, explicit_root=False, proof=None, force_explicit=False):
    mode = ([f'--legacy-typescript-v8-closed-{proof}-record-preview'] if proof else
            [] if not force_explicit and (ordinary or closed_auto or args.flat_ordinary or args.flat_test_ordinary)
            else [explicit_mode])
    root = ['--root', str(fixture)] if explicit_root else []
    result = subprocess.run(
        [*candidate, 'index', '--record', '--json', *mode, *root],
        cwd=fixture, env=env, capture_output=True, timeout=90,
    )
    for extension, content in [('stdout', result.stdout), ('stderr', result.stderr),
                               ('exit', f'{result.returncode}\n'.encode())]:
        (evidence / f'{name}.{extension}').write_bytes(content)
    assert result.returncode == expected, (name, result.returncode)
    return result

config = (workspace / 'config.json').read_bytes()
git_index = (fixture / '.git/index').read_bytes()

def repository_unchanged():
    assert (workspace / 'config.json').read_bytes() == config
    assert (fixture / '.git/index').read_bytes() == git_index
    assert not subprocess.check_output(
        [git, '--no-optional-locks', 'status', '--porcelain=v1', '-z', '--untracked-files=all'], cwd=fixture, env=env,
    )

def require_pristine():
    assert sorted(path.name for path in workspace.iterdir()) == ['config.json']
    repository_unchanged()

def refuse_unavailable_member(member, label, expected_diagnostic, *, ordinary=False, exact_stderr=None):
    original = member.with_name(member.name + '-retained')
    original_digest = hashlib.sha256(member.read_bytes()).digest()
    member.rename(original)
    try:
        missing = invoke(f'missing-{label}', 1, ordinary=ordinary)
        assert not missing.stdout and missing.stderr
        if exact_stderr is not None:
            assert missing.stderr == exact_stderr
        require_pristine()
        try:
            with member.open('xb') as altered:
                altered.truncate(original.stat().st_size)
            member.chmod(original.stat().st_mode & 0o777)
            wrong = invoke(f'altered-{label}', 1, ordinary=ordinary)
            assert not wrong.stdout and expected_diagnostic in wrong.stderr
            if exact_stderr is not None:
                assert wrong.stderr == exact_stderr
            require_pristine()
        finally:
            member.unlink(missing_ok=True)
    finally:
        original.rename(member)
    assert hashlib.sha256(member.read_bytes()).digest() == original_digest

require_pristine()
if args.flat_ordinary:
    alias = evidence / 'raw-root-alias'
    alias.symlink_to(fixture, target_is_directory=True)
    try:
        aliased = subprocess.run(
            [*candidate, 'index', '--record', '--json', '--root', alias],
            cwd=evidence, env=env, capture_output=True, timeout=90,
        )
        assert aliased.returncode == 2 and not aliased.stdout
        assert aliased.stderr == b'semctx: command or repository outside native preview scope\n'
        require_pristine()
    finally:
        alias.unlink()

    sql = evidence / 'sql-with-ignored-dependencies'
    (sql / '.semctx').mkdir(parents=True)
    (sql / 'node_modules').mkdir()
    (sql / 'migrations').mkdir()
    sql_config = json.loads(config)
    sql_config['include'] = ['src/**/*.ts']
    (sql / '.semctx/config.json').write_text(json.dumps(sql_config) + '\n')
    (sql / '.gitignore').write_text('.semctx/\nnode_modules/\n')
    (sql / 'node_modules/ignored.txt').write_text('ignored dependency inventory\n')
    (sql / 'migrations/schema.sql').write_text('CREATE TABLE account (id integer);\n')
    for command in [
        ['init', '-q'],
        ['add', '--', '.gitignore', 'migrations/schema.sql'],
        ['-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.test', 'commit', '-qm', 'SQL only'],
    ]:
        subprocess.run([git, *command], cwd=sql, env=env, check=True, timeout=20)
    sql_index = (sql / '.git/index').read_bytes()
    routed = subprocess.run(
        [*candidate, 'index', '--record', '--json'], cwd=sql, env=env, capture_output=True, timeout=90,
    )
    assert routed.returncode == 0 and not routed.stderr, routed.stderr
    assert json.loads(routed.stdout)['verification']['report']['verdict'] == 'PASS'
    assert json.loads((sql / '.semctx/verification-state.json').read_bytes())['version'] == 3
    assert (sql / '.git/index').read_bytes() == sql_index
if linux_flat and not args.installed_cli_alias and not args.flat_test_ts_extras:
    ordinary = invoke('ordinary-outside-flat-preview', 2, ordinary=True)
    assert not ordinary.stdout
    assert ordinary.stderr == b'semctx: command or repository outside native preview scope\n'
    require_pristine()

def verify_arm64_reference():
    receipt_argument, expected_digest = args.linux_arm64_flat_test_receipt
    receipt = Path(receipt_argument)
    assert receipt.is_file() and not receipt.is_symlink() and receipt.stat().st_size <= 64 * 1024
    raw = receipt.read_bytes()
    assert hashlib.sha256(raw).hexdigest() == expected_digest
    coordinate = json.loads(raw)
    assert coordinate['schemaVersion'] == 3 and coordinate['profile'] == 'gnu-arm64-v8-flat-test-prebuild'
    assert coordinate['workerTarget'] == 'aarch64-unknown-linux-musl'
    package = json.loads((bundle / 'package.json').read_bytes())
    assert package['name'] == bundle.name == 'semctx-native-preview-linux-arm64'
    assert cli == bundle.parent / '.bin/semctx'
    assert package['semctxGnu217ProductPreview']['v8'] == coordinate
    assert coordinate.get('tsExtrasRecordMode') == ('ordinary' if args.linux_arm64_flat_ordinary_forward else None)
    fixture_coordinate = coordinate['tsExtras']
    assert fixture_coordinate['fixtureHead'] == '3ad702542b620506aef816470dda55973d222e3d'
    assert fixture_coordinate['fixtureTree'] == '1d429160f9c58b1244eb61dad794358ce83c7c51'
    for ref, key in [('HEAD', 'fixtureHead'), ('HEAD^{tree}', 'fixtureTree')]:
        actual = subprocess.check_output([git, '--no-replace-objects', 'rev-parse', '--verify', ref], cwd=fixture, env=env)
        assert actual == fixture_coordinate[key].encode() + b'\n'
    limits = {
        'stock.db': 64 * 1024 * 1024, 'stock-index.stdout': 4 * 1024 * 1024,
        'stock-v3.json': 1024 * 1024, 'receipt.json': 64 * 1024,
        'stock-index.stderr': 0, 'stock-index.exit': 64, 'bun-version.stdout': 64,
    }

    def check_member(path, measured, limit):
        assert path.is_file() and not path.is_symlink()
        assert path.stat().st_size == measured['size'] <= limit
        assert hashlib.sha256(path.read_bytes()).hexdigest() == measured['sha256']

    measurements = fixture_coordinate['bunReference']
    assert set(measurements) == set(limits) == {path.name for path in reference.iterdir()}
    for name, limit in limits.items():
        check_member(reference / name, measurements[name], limit)
    assert (reference / 'bun-version.stdout').read_bytes() == b'1.4.3\n'
    assert (reference / 'stock-index.exit').read_bytes() == b'0\n'
    check_member(workspace / 'config.json', fixture_coordinate['fixtureConfig'], 1024 * 1024)
    for name, limit in [('libexec/v8-overlay', 64 * 1024 * 1024),
                        ('libexec/v8-inputs/flat-test-coverage.js', 32 * 1024 * 1024)]:
        check_member(bundle / name, coordinate['runtime'][name], limit)
    return expected_digest


if linux_arm_flat_test:
    arm64_receipt_digest = verify_arm64_reference()

stock = json.loads((reference / 'stock-index.stdout').read_bytes())
if args.flat_test_coverage:
    expected_tests, expected_contracts = (48, 24) if args.flat_test_ts_extras else (1, 1)
    assert stock["nodeKinds"].get("test") == expected_tests and stock["claimKinds"] == {"contract": expected_contracts}
    assert stock["verification"]["report"]["verdict"] == "PASS"
if linux_flat:
    assert (stock['claims'] == 0) == (args.linux_x64_flat_verdict == 'claimless')
assert stock['freshnessSeal']['repositoryRoot'] == str(fixture), 'stock reference used a different checkout path'
expected_exit = int((reference / 'stock-index.exit').read_text())
fixture_head = json.loads((reference / 'receipt.json').read_bytes())['fixtureHead']
if args.flat_test_ts_extras:
    assert fixture_head == '3ad702542b620506aef816470dda55973d222e3d'
    assert subprocess.check_output([git, 'rev-parse', '--verify', 'HEAD'], cwd=fixture, env=env).decode().strip() == fixture_head
    if not args.flat_test_ordinary and not linux_arm_flat_test:
        ordinary = invoke('ordinary-outside-flat-test-preview', 2, ordinary=True)
        assert not ordinary.stdout
        assert ordinary.stderr == b'semctx: command or repository outside native preview scope\n'
        require_pristine()

    distribution = fixture / 'distribution'
    distribution.mkdir()
    try:
        (distribution / 'index.js').write_text('export {};\n')
        (distribution / 'index.d.ts').write_text('export {};\n')
        refused = invoke('present-distribution-namespace', 1, force_explicit=True)
        assert not refused.stdout
        assert b'nontracked directory material refused: distribution' in refused.stderr
        require_pristine()
    finally:
        shutil.rmtree(distribution)
if args.claimful_refusal:
    assert expected_exit == 0 and stock['claims'] > 0
    refused = invoke('claimful-record', 1)
    assert refused.stdout == b''
    if args.darwin_suspended:
        assert refused.stderr == b'semctx: [LEGACY_TYPESCRIPT_INDEX_PREVIEW_REFUSED] worker status 256\n'
    else:
        assert b'pinned V8 worker refused closed workspace observation' in refused.stderr
    require_pristine()
    (evidence / 'receipt.json').write_text(json.dumps({
        'fixtureHead': fixture_head, 'stockClaims': stock['claims'],
        'privateClaimlessProfileRefusedBeforeWrite': True,
    }) + '\n')
    raise SystemExit(0)

worker_diagnostic = (b'Darwin V8 package member digest mismatch' if args.darwin_suspended
                     else b'V8 package member digest mismatch')
if not args.quickjs_precedence:
    refuse_unavailable_member(worker, 'worker', worker_diagnostic)
if dependency_free:
    claim_proof = bundle / 'libexec/v8-inputs/dependency-free-claim-proof.js'
    refuse_unavailable_member(claim_proof, 'claim-proof', b'pinned V8 worker refused overlay observation')
if closed_profile and not args.quickjs_precedence:
    assert (stock['claims'] == 0) == closed_claimless
    claim_proof = bundle / f'libexec/v8-inputs/{closed_proof}-proof.js'
    if args.darwin_suspended:
        refuse_unavailable_member(
            claim_proof, f'{closed_proof}-proof', b'worker status 256',
            exact_stderr=b'semctx: [LEGACY_TYPESCRIPT_INDEX_PREVIEW_REFUSED] worker status 256\n',
        )
    else:
        refuse_unavailable_member(claim_proof, f'{closed_proof}-proof', b'pinned V8 worker refused closed workspace observation')

if closed_auto and not args.quickjs_precedence:
    opposite = 'claimless' if closed_auto == 'direct-types' else 'direct-types'
    wrong = invoke('wrong-explicit-proof', 1, proof=opposite)
    assert not wrong.stdout and b'worker status 256' in wrong.stderr
    require_pristine()
    hidden_member = bundle / f'libexec/v8-inputs/closed-{opposite}-proof.js'
elif args.quickjs_precedence:
    hidden_member = worker
else:
    hidden_member = None

def sqlite_observation(path):
    with closing(sqlite3.connect(path.as_uri() + '?mode=ro&immutable=1', uri=True)) as db:
        db.row_factory = sqlite3.Row
        return {
            'schema': [dict(row) for row in db.execute(
                'SELECT type,name,tbl_name,sql FROM sqlite_master ORDER BY type,name'
            )],
            'tables': {table: [dict(row) for row in db.execute(f'SELECT * FROM {table} ORDER BY 1')]
                       for table in ('nodes', 'edges', 'evidence', 'claims', 'meta', 'task_frames', 'context_packs')},
        }

def comparison(report, observation, state_raw):
    for table, rows in observation['tables'].items():
        for row in rows:
            for field in {'tags', 'evidence', 'metadata', 'subject_node_ids', 'evidence_ids'} & row.keys():
                row[field] = json.loads(row[field])
            if table == 'meta' and row['key'].startswith(('plane_a_', 'control_')):
                row['value'] = json.loads(row['value'])
    meta = {row['key']: row for row in observation['tables']['meta']}
    assert len(meta) == 10
    clock = meta['indexed_at']['value']
    assert re.fullmatch(r'\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z', clock)
    datetime.fromisoformat(clock.replace('Z', '+00:00'))
    control = meta['control_index_snapshot_v1']['value']
    plane = meta['plane_a_index_snapshot_v1']['value']
    seal = report['freshnessSeal']
    state = json.loads(state_raw)
    assert control['capturedAt'] == plane['capturedAt'] == seal['indexedAt'] == state['recordedAt'] == clock
    assert state['verdict'] == report['verification']['report']['verdict']
    snapshot_hash = control['planeAIndexSnapshotHash']
    assert seal['planeAIndexSnapshotHash'] == seal['indexedPlaneAIndexSnapshotHash'] == snapshot_hash
    for value in (snapshot_hash, seal['sealHash']):
        assert re.fullmatch(r'sha256:[a-f0-9]{64}', value)
    meta['indexed_at']['value'] = control['capturedAt'] = plane['capturedAt'] = seal['indexedAt'] = '<clock>'
    control['planeAIndexSnapshotHash'] = seal['planeAIndexSnapshotHash'] = seal['indexedPlaneAIndexSnapshotHash'] = '<clock-bound-plane>'
    seal['sealHash'] = '<clock-bound-seal>'
    assert state_raw.count(clock.encode()) == 1
    return report, observation, state_raw.replace(clock.encode(), b'<clock>')

stock_db = sqlite_observation(reference / 'stock.db') if dependency_free or closed_profile or installed_zod or flat_dependency else json.loads((reference / 'stock-sqlite.json').read_bytes())
stock_observation = comparison(
    stock, stock_db, (reference / 'stock-v3.json').read_bytes()
)

if linux_arm_flat_test:
    refuse_unavailable_member(worker, 'pinned-ordinary-worker', b'V8 package member digest mismatch', ordinary=True)
    historical = invoke('pinned-ordinary-record', expected_exit, ordinary=True)
    assert historical.stderr == (reference / 'stock-index.stderr').read_bytes()
    assert sorted(path.name for path in workspace.iterdir()) == ['config.json', 'semctx.db', 'verification-state.json']
    repository_unchanged()
    assert comparison(json.loads(historical.stdout), sqlite_observation(database), v3.read_bytes()) == stock_observation
    database.unlink()
    v3.unlink()
    require_pristine()

if hidden_member is None:
    native = invoke('record', expected_exit)
else:
    hidden = hidden_member.with_name(hidden_member.name + '-retained')
    hidden_member.rename(hidden)
    try:
        native = invoke('record', expected_exit)
    finally:
        hidden.rename(hidden_member)
assert native.stderr == (reference / 'stock-index.stderr').read_bytes()
assert sorted(path.name for path in workspace.iterdir()) == ['config.json', 'semctx.db', 'verification-state.json']
repository_unchanged()

actual_db = sqlite_observation(database)
database_bytes = database.read_bytes()
actual_v3 = v3.read_bytes()
(evidence / 'record-sqlite.json').write_text(json.dumps(actual_db) + '\n')
(evidence / 'record-v3.json').write_bytes(actual_v3)
assert comparison(json.loads(native.stdout), actual_db, actual_v3) == stock_observation
if not args.quickjs_precedence:
    unsupported_incumbent = closed_auto or args.flat_test_ordinary
    incumbent = invoke('existing-index', 2 if unsupported_incumbent else 1)
    if unsupported_incumbent:
        assert incumbent.stderr == b'semctx: command or repository outside native preview scope\n'
    assert not incumbent.stdout and incumbent.stderr
    repository_unchanged()
    assert sorted(path.name for path in workspace.iterdir()) == ['config.json', 'semctx.db', 'verification-state.json']
    assert database.read_bytes() == database_bytes and v3.read_bytes() == actual_v3
recorded_read = args.flat_test_ts_extras and (
    args.darwin_suspended or args.recorded_linux_flat_reader or args.linux_arm64_flat_ordinary_forward
)
if recorded_read:
    bun = Path(shutil.which('bun')).resolve(strict=True)
    assert subprocess.check_output([bun, '--version'], env=env, timeout=10).strip() == b'1.4.3'
    stock_entry = Path(__file__).resolve().parents[4] / 'apps/cli/src/index.ts'
    reader_env = {**env, 'BUN_RUNTIME_TRANSPILER_CACHE_PATH': '0', 'GIT_OPTIONAL_LOCKS': '0', 'NO_COLOR': '1'}
    retained = {path: path.stat().st_ino for path in (database, v3)}
    if args.darwin_suspended or args.linux_arm64_flat_ordinary_forward:
        stock_tools = stock_entry.parents[3] / 'packages/mcp-server/src/tools.ts'
        unseeded = sqlite_observation(database)['tables']
        task = subprocess.run(
            [bun, '--no-install', '-e',
             'const {prepareTaskTool} = await import(process.argv[1]); '
             'const result = await prepareTaskTool(process.argv[2], {task: "Review safe exported helper behavior", mode: "review"}); '
             'console.log(JSON.stringify({taskFrame: result.taskFrame.id, contextPack: result.contextPack.taskFrame.id}));',
             stock_tools, fixture],
            cwd=fixture, env=reader_env, capture_output=True, timeout=90,
        )
        assert task.returncode == 0 and not task.stderr, task
        (evidence / 'recorded-reader-context.json').write_bytes(task.stdout)
        identifiers = json.loads(task.stdout)
        seeded = sqlite_observation(database)['tables']
        assert [row['id'] for row in seeded['task_frames']] == [identifiers['taskFrame']]
        assert [row['id'] for row in seeded['context_packs']] == [identifiers['contextPack']]
        assert all(seeded[table] == unseeded[table] for table in ('nodes', 'edges', 'evidence', 'claims', 'meta'))
        assert v3.read_bytes() == actual_v3
        assert all(path.stat().st_ino == inode for path, inode in retained.items())
        repository_unchanged()
        database_bytes = database.read_bytes()
    read_cases = [
        ('status', ['status', '--json'], 0),
        ('index-health', ['index-health', '--json'], 2),
    ]
    if args.darwin_suspended:
        read_cases.extend(
            (f'verify-{name}', ['verify', 'diff', '--format', name], 0)
            for name in ('json', 'text', 'github')
        )
    for command, read_args, expected_read_exit in read_cases:
        results = []
        for implementation, executable in [('stock', [bun, '--no-install', stock_entry]), ('native', candidate)]:
            observed = subprocess.run(
                [*executable, *read_args], cwd=fixture, env=reader_env,
                capture_output=True, timeout=90,
            )
            for extension, content in [('stdout', observed.stdout), ('stderr', observed.stderr),
                                       ('exit', f'{observed.returncode}\n'.encode())]:
                (evidence / f'recorded-{command}-{implementation}.{extension}').write_bytes(content)
            assert observed.returncode == expected_read_exit and not observed.stderr, (command, implementation, observed)
            if command in ('status', 'index-health'):
                report = json.loads(observed.stdout)
                freshness = report if command == 'status' else report['freshness']
                assert freshness['verdict'] == 'FRESH' and freshness['canRunHighRiskControl'] is True
                if command == 'index-health':
                    assert report['coverage']['status'] == 'partial'
                    assert report['coverage']['candidates'] == len(report['candidates']) > 0
                    assert report['evaluations']['decisions']
            if command == 'verify-json':
                report = json.loads(observed.stdout)
                assert report['verdict'] == 'PASS' and report['changedFiles'] == [] and report['findings'] == []
            assert database.read_bytes() == database_bytes and v3.read_bytes() == actual_v3
            assert all(path.stat().st_ino == inode for path, inode in retained.items())
            assert sorted(path.name for path in workspace.iterdir()) == ['config.json', 'semctx.db', 'verification-state.json']
            repository_unchanged()
            results.append(observed.stdout)
        assert results[0] == results[1], f'recorded {command} differs from Bun'
    if (args.darwin_suspended and args.flat_test_ordinary) or args.installed_mcp_alias:
        checkout = stock_entry.parents[3]
        alias = args.installed_mcp_alias
        if alias is None:
            alias = evidence / 'semctx-mcp'
            alias.symlink_to(bundle / 'semctx')
        else:
            assert alias.is_absolute() and alias.name == 'semctx-mcp'
            assert alias.parent == args.installed_cli_alias.parent
            assert alias.is_symlink() and alias.resolve(strict=True) == bundle / 'semctx-mcp'
            assert alias.read_bytes() == cli.read_bytes()
        mcp = subprocess.run(
            [bun, '--no-install', checkout / 'packages/mcp-server/test/typescript-status-witness.ts',
             fixture, alias, checkout / 'packages/mcp-server/src/index.ts', tools, evidence],
            cwd=fixture, env=reader_env, capture_output=True, timeout=8 * 15 + 35,
        )
        (evidence / 'recorded-mcp-status.jsonl').write_bytes(mcp.stdout)
        (evidence / 'recorded-mcp-status.stderr').write_bytes(mcp.stderr)
        assert mcp.returncode == 0 and not mcp.stderr, mcp
        if not args.linux_arm64_flat_ordinary_forward:
            cleanup = subprocess.run(
                [sys.executable, '-B', Path(__file__).with_name('mcp-status-cleanup-witness.py'),
                 fixture, alias, tools, evidence],
                cwd=fixture, env=reader_env, capture_output=True, timeout=60,
            )
            (evidence / 'recorded-mcp-cleanup.jsonl').write_bytes(cleanup.stdout)
            (evidence / 'recorded-mcp-cleanup.stderr').write_bytes(cleanup.stderr)
            assert cleanup.returncode == 0 and not cleanup.stderr, cleanup
        assert database.read_bytes() == database_bytes and v3.read_bytes() == actual_v3
        assert all(path.stat().st_ino == inode for path, inode in retained.items())
        assert sorted(path.name for path in workspace.iterdir()) == ['config.json', 'semctx.db', 'verification-state.json']
        repository_unchanged()
if args.recorded_linux_flat_reader or args.linux_arm64_flat_ordinary_forward:
    def refuse_read(label, expected_state):
        for command in ('status', 'index-health'):
            failed = subprocess.run(
                [*candidate, command, '--json'], cwd=fixture, env=reader_env,
                capture_output=True, timeout=90,
            )
            for extension, content in [('stdout', failed.stdout), ('stderr', failed.stderr),
                                       ('exit', f'{failed.returncode}\n'.encode())]:
                (evidence / f'recorded-{label}-{command}.{extension}').write_bytes(content)
            assert failed.returncode == 2 and not failed.stdout, failed
            assert failed.stderr == b'semctx: command or repository outside native preview scope\n'
            assert database.read_bytes() == database_bytes and v3.read_bytes() == expected_state
            assert database.stat().st_ino == retained[database]
            assert sorted(path.name for path in workspace.iterdir()) == [
                'config.json', 'semctx.db', 'verification-state.json',
            ]
            repository_unchanged()

    proof = bundle / 'libexec/v8-inputs/flat-test-coverage.js'
    saved_proof = proof.with_suffix('.retained')
    proof.rename(saved_proof)
    try:
        refuse_read('missing-proof', actual_v3)
        assert v3.stat().st_ino == retained[v3]
    finally:
        saved_proof.rename(proof)
    state_backup = Path(tempfile.mkdtemp(prefix='.semctx-held-state-', dir=fixture.parent))
    saved_v3 = state_backup / v3.name
    v3.rename(saved_v3)
    try:
        assert actual_v3.count(b'"verdict": "PASS"') == 1
        altered = actual_v3.replace(b'"verdict": "PASS"', b'"verdict": "WARN"')
        v3.write_bytes(altered)
        refuse_read('altered-verdict', altered)
    finally:
        saved_v3.replace(v3)
        state_backup.rmdir()
    assert v3.read_bytes() == actual_v3 and v3.stat().st_ino == retained[v3]
if args.recorded_reader_phase_test:
    test_binary = args.recorded_reader_phase_test.resolve(strict=True)
    assert test_binary.parent == bundle
    test_result = subprocess.run(
        [test_binary, '--ignored', '--exact',
         'index_typescript_status::flat_test::actual_flat_read_refuses_semantic_input_created_after_db_readback'],
        cwd=fixture, env={**reader_env, 'SEMCTX_READ_PROOF_ROOT': str(fixture)},
        capture_output=True, timeout=90,
    )
    (evidence / 'recorded-readback-late-semantic.stdout').write_bytes(test_result.stdout)
    (evidence / 'recorded-readback-late-semantic.stderr').write_bytes(test_result.stderr)
    assert test_result.returncode == 0 and b'1 passed; 0 failed' in test_result.stdout, test_result
    assert database.read_bytes() == database_bytes and v3.read_bytes() == actual_v3
    assert all(path.stat().st_ino == inode for path, inode in retained.items())
    assert sorted(path.name for path in workspace.iterdir()) == ['config.json', 'semctx.db', 'verification-state.json']
    repository_unchanged()
    original_baseline = json.loads(actual_v3)
    immutable_baseline = {key: value for key, value in original_baseline.items() if key != 'recordedAt'}
    clock_preload = evidence / 'backdated-verification-clock.js'
    clock_preload.write_text("""const Clock = Date;
const fixed = Clock.parse("2000-01-01T00:00:00.000Z");
globalThis.Date = class extends Clock {
  constructor(...args) { super(...(args.length === 0 ? [fixed] : args)); }
  static now() { return fixed; }
};
""")
    records = []
    stock_renew = [bun, '--no-install', '--preload', clock_preload, stock_entry]
    for implementation, executable in [('stock', stock_renew), ('native', candidate)]:
        observed = subprocess.run(
            [*executable, 'verify', 'diff', '--record', '--json'],
            cwd=fixture, env=reader_env, capture_output=True, timeout=90,
        )
        assert observed.returncode == 0 and not observed.stderr, observed
        assert json.loads(observed.stdout)['verdict'] == 'PASS'
        recorded = json.loads(v3.read_bytes())
        clock = recorded.pop('recordedAt')
        assert re.fullmatch(r'\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z', clock)
        if implementation == 'stock':
            assert clock == '2000-01-01T00:00:00.000Z'
        assert recorded == immutable_baseline
        assert database.read_bytes() == database_bytes and database.stat().st_ino == retained[database]
        assert sorted(path.name for path in workspace.iterdir()) == ['config.json', 'semctx.db', 'verification-state.json']
        repository_unchanged()
        (evidence / f'renewed-verify-{implementation}.stdout').write_bytes(observed.stdout)
        (evidence / f'renewed-verification-state-{implementation}.json').write_bytes(v3.read_bytes())
        records.append(observed.stdout)
    assert records[0] == records[1]
    renewed = v3.read_bytes()
    followup = subprocess.run(
        [*candidate, 'verify', 'diff', '--json'],
        cwd=fixture, env=reader_env, capture_output=True, timeout=90,
    )
    assert followup.returncode == 0 and not followup.stderr and followup.stdout == records[0]
    assert v3.read_bytes() == renewed and database.read_bytes() == database_bytes
    repository_unchanged()
    backup = evidence / 'incumbent-before-actor'
    actor_copy = evidence / 'incumbent-actor-inode'
    original_inode = v3.stat().st_ino
    git_entry = tools / 'git'
    git_entry.unlink()
    git_entry.write_text(f"""#!/bin/sh
for path in .semctx/.verification-state-*; do
  if [ -f "$path" ] && [ ! -f "$SEMCTX_FIXTURE_PRIOR" ]; then
    /bin/mv .semctx/verification-state.json "$SEMCTX_FIXTURE_PRIOR" &&
    /bin/cp "$SEMCTX_FIXTURE_PRIOR" .semctx/verification-state.json &&
    /bin/ln .semctx/verification-state.json "$SEMCTX_FIXTURE_ACTOR" || exit 91
  fi
done
exec {shlex.quote(str(git))} "$@"
""")
    git_entry.chmod(0o755)
    try:
        late_env = {**reader_env, 'SEMCTX_FIXTURE_PRIOR': str(backup),
                    'SEMCTX_FIXTURE_ACTOR': str(actor_copy)}
        refused = subprocess.run(
            [*candidate, 'verify', 'diff', '--record', '--json'],
            cwd=fixture, env=late_env, capture_output=True, timeout=90,
        )
        assert refused.returncode == 1 and not refused.stdout, refused
        assert b'could not renew verification evidence: prior verification baseline changed' in refused.stderr
        assert backup.read_bytes() == v3.read_bytes() == renewed
        assert backup.stat().st_ino == original_inode != v3.stat().st_ino == actor_copy.stat().st_ino
        assert sorted(path.name for path in workspace.iterdir()) == ['config.json', 'semctx.db', 'verification-state.json']
        assert database.read_bytes() == database_bytes and database.stat().st_ino == retained[database]
        repository_unchanged()
    finally:
        if backup.exists():
            backup.replace(v3)
        git_entry.unlink()
        git_entry.symlink_to(git)
if args.flat_test_repeat:
    repeat = [*candidate, 'index', '--record', '--json', '--legacy-typescript-v8-flat-test-repeat-preview']
    prior_database, prior_state = database.read_bytes(), v3.read_bytes()
    database_inode, state_inode = database.stat().st_ino, v3.stat().st_ino

    def observe_repeat(name, command, runtime_env):
        result = subprocess.run(command, cwd=fixture, env=runtime_env, capture_output=True, timeout=90)
        for extension, content in [('stdout', result.stdout), ('stderr', result.stderr),
                                   ('exit', f'{result.returncode}\n'.encode())]:
            (evidence / f'repeat-{name}.{extension}').write_bytes(content)
        repository_unchanged()
        assert sorted(path.name for path in workspace.iterdir()) == [
            'config.json', 'semctx.db', 'verification-state.json',
        ]
        assert database.stat().st_ino == database_inode
        return result

    with closing(sqlite3.connect(database)) as writer:
        writer.execute('BEGIN IMMEDIATE')
        busy = observe_repeat('busy', repeat, reader_env)
        writer.rollback()
    assert busy.returncode == 1 and not busy.stdout and b'database is locked' in busy.stderr
    assert (database.read_bytes(), v3.read_bytes(), v3.stat().st_ino) == (
        prior_database, prior_state, state_inode,
    )

    repeated = observe_repeat('native', repeat, reader_env)
    assert repeated.returncode == 0 and not repeated.stderr, repeated
    assert v3.stat().st_ino != state_inode
    output = json.loads(repeated.stdout)
    assert output['verification']['recorded'] and output['verification']['report']['verdict'] == 'PASS'
    clock = output['freshnessSeal']['indexedAt']
    previous_meta = {row['key']: row['value'] for row in seeded['meta']}
    assert clock > previous_meta['indexed_at'] and clock > json.loads(prior_state)['recordedAt']
    repeated_db = sqlite_observation(database)
    repeated_state = v3.read_bytes()
    assert json.loads(repeated_state) == {**json.loads(prior_state), 'recordedAt': clock}
    for table in set(seeded) - {'meta'}:
        assert repeated_db['tables'][table] == seeded[table], table

    database.write_bytes(prior_database)
    v3.write_bytes(prior_state)
    restored_inode = v3.stat().st_ino
    clock_source = stock_entry.parents[3] / 'rust/rust-extract/sealed-reader/tests/clock.mjs'
    reference_repeat = observe_repeat(
        'stock', [bun, '--no-install', '--preload', clock_source, stock_entry,
                  'index', '--record', '--json', '--workers', '1'],
        {**reader_env, 'SEMCTX_FIXTURE_CAPTURED_AT': clock},
    )
    assert reference_repeat.returncode == 0 and not reference_repeat.stderr, reference_repeat
    assert v3.stat().st_ino != restored_inode
    assert reference_repeat.stdout == repeated.stdout
    assert sqlite_observation(database) == repeated_db and v3.read_bytes() == repeated_state
database.unlink()
v3.unlink()
require_pristine()
if linux_flat and (args.installed_cli_alias or args.omp_cache_cli) and not linux_flat_ordinary:
    expected_fixture = {
        "claimless": "e791ea71aa83e92ab77ee8aac03a2bf61adfc69b",
        "direct-types": "03eb2100fc59b8f6e57c7e8f205a19a0634a3708",
    }[args.linux_x64_flat_verdict] if not args.flat_test_ts_extras else '3ad702542b620506aef816470dda55973d222e3d'
    assert fixture_head == expected_fixture
    assert subprocess.check_output([git, "rev-parse", "--verify", "HEAD"], cwd=fixture, env=env).decode().strip() == expected_fixture

    def refuse_ordinary(name):
        result = invoke(name, 2, ordinary=True)
        assert not result.stdout
        assert result.stderr == b"semctx: command or repository outside native preview scope\n"
        require_pristine()

    refuse_ordinary("ordinary-with-worker")
    held = worker.with_name(worker.name + "-ordinary-held")
    worker.rename(held)
    try:
        refuse_ordinary("ordinary-without-worker")
    finally:
        held.rename(worker)

feature_off = os.environ.get('SEMCTX_V8_FEATURE_OFF_CLI')
if feature_off:
    disabled = subprocess.run(
        [Path(feature_off).resolve(strict=True), 'index', '--record', '--json'],
        cwd=fixture, env=env, capture_output=True, timeout=90,
    )
    assert disabled.returncode != 0
    require_pristine()
if flat_dependency:
    proof = 'flat-test-coverage' if args.flat_test_coverage else 'flat-claims-proof'
    refuse_unavailable_member(bundle / f'libexec/v8-inputs/{proof}.js', proof, b'worker status 256')
if installed_zod:
    refuse_unavailable_member(bundle / 'libexec/v8-inputs/installed-zod-inventory.json',
                              'ledger', b'pinned producer digest mismatch')
    refuse_unavailable_member(bundle / 'libexec/v8-inputs/installed-zod-claim-proof.js',
                              'installed-zod-claim-proof', b'worker status 256')
if installed_zod or flat_dependency:
    relative_dependency = ('node_modules/@sindresorhus/tsconfig/tsconfig.json'
                           if args.flat_test_inherited or ((linux_flat or linux_arm_flat_test) and args.flat_test_ts_extras) else
                           'node_modules/expect-type/LICENSE' if args.flat_test_coverage else
                           'node_modules/zod/LICENSE' if installed_zod else 'node_modules/typescript/LICENSE.txt')
    dependency = fixture / relative_dependency
    backup_directory = Path(tempfile.mkdtemp(prefix='.semctx-held-dependency-', dir=fixture.parent))
    backup = backup_directory / 'held-license'
    marker = evidence / 'dependency-drift-triggered'
    git_alias = tools / 'git'
    try:
        git_alias.unlink()
        for phase in ('database', 'verification'):
            stage = '.python-index-*' if phase == 'database' else '.verification-state-*'
            script = f'''#!/bin/sh
for stage in .semctx/{stage}; do
    if test -e "$stage" && test ! -e {shlex.quote(str(marker))}; then
        /bin/mv {shlex.quote(str(dependency))} {shlex.quote(str(backup))} || exit 99
        /bin/cp -p {shlex.quote(str(backup))} {shlex.quote(str(dependency))} || exit 99
        : > {shlex.quote(str(marker))}
        break
    fi
done
exec {shlex.quote(str(git))} "$@"
'''
            git_alias.write_text(script)
            git_alias.chmod(0o755)
            failed = invoke(f'late-dependency-{phase}', 1)
            assert marker.is_file()
            if phase == 'database':
                assert failed.stdout == b''
            else:
                assert json.loads(failed.stdout) == {
                    'indexRebuilt': True, 'evidenceRecorded': False,
                    'cause': f'retained overlay input changed: {relative_dependency}',
                }
            assert b'retained overlay input changed' in failed.stderr, failed.stderr
            assert not v3.exists() and database.is_file() == (phase == 'verification')
            if database.is_file():
                recovered = sqlite_observation(database)
                published = json.loads((evidence / 'record-sqlite.json').read_bytes())
                assert {row['key'] for row in recovered['tables']['meta']} == {
                    row['key'] for row in published['tables']['meta']}
                assert recovered['tables']['claims'] == published['tables']['claims']
                if linux_arm_flat_test:
                    for observed in (recovered, published):
                        meta = {row['key']: row for row in observed['tables']['meta']}
                        assert len(meta) == 10
                        clock = meta['indexed_at']['value']
                        datetime.fromisoformat(clock.replace('Z', '+00:00'))
                        meta['indexed_at']['value'] = '<clock>'
                        for key in ('control_index_snapshot_v1', 'plane_a_index_snapshot_v1'):
                            snapshot = json.loads(meta[key]['value'])
                            assert snapshot['capturedAt'] == clock
                            snapshot['capturedAt'] = '<clock>'
                            if key == 'control_index_snapshot_v1':
                                assert re.fullmatch(r'sha256:[a-f0-9]{64}', snapshot['planeAIndexSnapshotHash'])
                                snapshot['planeAIndexSnapshotHash'] = '<clock-bound-plane>'
                            meta[key]['value'] = snapshot
                    assert recovered == published
                database.unlink()
            assert dependency.read_bytes() == backup.read_bytes()
            if linux_arm_flat_test:
                assert dependency.stat().st_ino != backup.stat().st_ino
            backup.replace(dependency)
            marker.unlink()
            require_pristine()
    finally:
        if backup.exists():
            backup.replace(dependency)
        git_alias.unlink(missing_ok=True)
        git_alias.symlink_to(git)
        backup_directory.rmdir()
if not closed_profile and not installed_zod and not flat_dependency:
    refuse_unavailable_member(worker, 'ordinary-worker', b'V8 package member digest mismatch', ordinary=True)
    ordinary = invoke('ordinary-record', expected_exit, ordinary=True, explicit_root=dependency_free)
    assert ordinary.stderr == native.stderr
    assert sorted(path.name for path in workspace.iterdir()) == ['config.json', 'semctx.db', 'verification-state.json']
    repository_unchanged()
    assert comparison(json.loads(ordinary.stdout), sqlite_observation(database), v3.read_bytes()) == stock_observation
    if dependency_free and (args.omp_cache_cli or args.selector_node):
        database.unlink()
        v3.unlink()
        require_pristine()
linux_flat_explicit_also = linux_flat_ordinary and args.installed_mcp_alias
if linux_flat_explicit_also:
    require_pristine()
    explicit = invoke('explicit-ts-extras-record', expected_exit, force_explicit=True)
    assert explicit.stderr == native.stderr
    assert sorted(path.name for path in workspace.iterdir()) == ['config.json', 'semctx.db', 'verification-state.json']
    repository_unchanged()
    assert comparison(json.loads(explicit.stdout), sqlite_observation(database), v3.read_bytes()) == stock_observation
    database.unlink()
    v3.unlink()
    require_pristine()
@contextmanager
def temporary_arm64_descendant():
    git_directory = fixture / '.git'
    identity = git_directory.lstat()
    assert stat.S_ISDIR(identity.st_mode)
    scratch = Path(tempfile.mkdtemp(prefix='.semctx-forward-git-', dir=fixture.parent))
    copied, original = scratch / 'working', scratch / 'original'
    try:
        assert scratch.stat().st_dev == identity.st_dev
        entries = list(git_directory.rglob('*'))
        assert len(entries) <= 512
        total = 0
        for path in entries:
            facts = path.lstat()
            assert stat.S_ISREG(facts.st_mode) or stat.S_ISDIR(facts.st_mode), path
            total += facts.st_size if stat.S_ISREG(facts.st_mode) else 0
        assert total <= 4 * 1024 * 1024
        require_pristine()
        shutil.copytree(git_directory, copied)
        git_directory.rename(original)
        try:
            copied.rename(git_directory)
            try:
                def checked_git(*argv, data=None, environment=env):
                    return subprocess.run(
                        [git, '--no-replace-objects', '-c', 'maintenance.auto=false', *argv],
                        cwd=fixture, env=environment, input=data, capture_output=True, timeout=30, check=True,
                    ).stdout.rstrip(b'\n').decode('ascii')

                assert checked_git('rev-parse', '--verify', 'HEAD') == fixture_head
                tree = checked_git('rev-parse', '--verify', 'HEAD^{tree}')
                stamp = '2024-06-02T10:00:00Z'
                author = {
                    **env, 'GIT_AUTHOR_NAME': 'Semctx fixture', 'GIT_AUTHOR_EMAIL': 'fixture@example.invalid',
                    'GIT_COMMITTER_NAME': 'Semctx fixture', 'GIT_COMMITTER_EMAIL': 'fixture@example.invalid',
                    'GIT_AUTHOR_DATE': stamp, 'GIT_COMMITTER_DATE': stamp,
                }
                descendant = checked_git(
                    '-c', 'commit.gpgsign=false', 'commit-tree', tree, '-p', fixture_head,
                    data=b'Semctx ordinary TypeScript route at an unpinned HEAD\n', environment=author,
                )
                assert re.fullmatch(r'[a-f0-9]{40}', descendant) and descendant != fixture_head
                checked_git('update-ref', '--no-deref', 'HEAD', descendant, fixture_head)
                assert checked_git('rev-parse', '--verify', 'HEAD^{tree}') == tree
                assert checked_git('rev-parse', '--verify', 'HEAD^') == fixture_head
                require_pristine()
                yield descendant, tree
                assert checked_git('rev-parse', '--verify', 'HEAD') == descendant
                assert checked_git('rev-parse', '--verify', 'HEAD^{tree}') == tree
                require_pristine()
            finally:
                git_directory.rename(copied)
        finally:
            original.rename(git_directory)
    finally:
        if not original.exists():
            shutil.rmtree(scratch)
    assert git_directory.stat().st_ino == identity.st_ino
    require_pristine()


def arm64_forward_json(bun, stock_entry, reader_env):
    receipt = {}
    with temporary_arm64_descendant() as (descendant, tree):
        refuse_unavailable_member(worker, 'arm64-forward-worker', b'V8 package member digest mismatch', ordinary=True)
        refuse_unavailable_member(bundle / 'libexec/v8-inputs/flat-test-coverage.js', 'arm64-forward-coverage-proof',
                                  b'worker status 256', ordinary=True)
        results = []
        for implementation, executable in [('stock', [bun, '--no-install', stock_entry]), ('native', candidate)]:
            require_pristine()
            try:
                completed = subprocess.run(
                    [*executable, 'index', '--record', '--json'],
                    cwd=fixture, env=reader_env, capture_output=True, timeout=90,
                )
                for suffix, value in [('stdout', completed.stdout), ('stderr', completed.stderr),
                                      ('exit', f'{completed.returncode}\n'.encode())]:
                    (evidence / f'arm64-forward-json-{implementation}.{suffix}').write_bytes(value)
                assert completed.returncode == 0 and not completed.stderr, completed
                assert sorted(path.name for path in workspace.iterdir()) == [
                    'config.json', 'semctx.db', 'verification-state.json',
                ]
                repository_unchanged()
                report = json.loads(completed.stdout)
                state = v3.read_bytes()
                assert report['freshnessSeal']['repositoryRoot'] == str(fixture)
                seal = report['freshnessSeal']
                assert seal['headAtCapture'] == seal['indexedHeadCommit'] == json.loads(state)['headCommit'] == descendant
                if implementation == 'stock':
                    receipt = {
                        'sameRoot': str(fixture), 'descendantHead': descendant, 'tree': tree,
                        'bunStdoutSha256': hashlib.sha256(completed.stdout).hexdigest(),
                        'bunSqliteSha256': hashlib.sha256(database.read_bytes()).hexdigest(),
                        'bunV3Sha256': hashlib.sha256(state).hexdigest(),
                    }
                assert report['verification']['report']['verdict'] == 'PASS'
                results.append((*comparison(report, sqlite_observation(database), state),
                                tuple(path.stat().st_mode & 0o777 for path in (database, v3))))
            finally:
                for path in (database, v3):
                    path.unlink(missing_ok=True)
            require_pristine()
        assert results[0] == results[1]
    return receipt


if args.linux_arm64_flat_ordinary_forward:
    bun = Path(shutil.which('bun')).resolve(strict=True)
    assert subprocess.check_output([bun, '--version']) == b'1.4.3\n'
    stock_entry = Path(__file__).resolve().parents[4] / 'apps/cli/src/index.ts'
    reader_env = {**env, 'BUN_RUNTIME_TRANSPILER_CACHE_PATH': '0', 'GIT_OPTIONAL_LOCKS': '0', 'NO_COLOR': '1'}
    arm64_forward_receipt = arm64_forward_json(bun, stock_entry, reader_env)
    assert verify_arm64_reference() == arm64_receipt_digest
if args.flat_test_ordinary or args.linux_arm64_flat_ordinary_forward:
    try:
        text_observations = []
        for implementation, executable in [('stock', [bun, '--no-install', stock_entry]), ('native', candidate)]:
            require_pristine()
            observed = subprocess.run(
                [*executable, 'index', '--record'], cwd=fixture, env=reader_env,
                capture_output=True, timeout=90,
            )
            for extension, content in [('stdout', observed.stdout), ('stderr', observed.stderr),
                                       ('exit', f'{observed.returncode}\n'.encode())]:
                (evidence / f'ordinary-record-text-{implementation}.{extension}').write_bytes(content)
            assert observed.returncode == 0 and not observed.stderr, observed
            stdout, seals = re.subn(rb'(?m)^seal sha256:[a-f0-9]{64}$', b'seal <clock-bound>', observed.stdout)
            assert seals == 1
            sql = sqlite_observation(database)
            metadata = {row['key']: row for row in sql['tables']['meta']}
            assert len(metadata) == 10
            indexed_at = metadata['indexed_at']['value']
            metadata['indexed_at']['value'] = '<clock>'
            for key in ('control_index_snapshot_v1', 'plane_a_index_snapshot_v1'):
                snapshot = json.loads(metadata[key]['value'])
                assert snapshot['capturedAt'] == indexed_at
                snapshot['capturedAt'] = '<clock>'
                if key == 'control_index_snapshot_v1':
                    snapshot['planeAIndexSnapshotHash'] = '<clock-bound-plane>'
                metadata[key]['value'] = snapshot
            state = v3.read_bytes()
            checkpoint = json.loads(state)
            assert checkpoint['recordedAt'] == indexed_at and state.count(indexed_at.encode()) == 1
            assert checkpoint['version'] == 3 and checkpoint['verdict'] == 'PASS'
            if args.linux_arm64_flat_ordinary_forward:
                assert checkpoint['headCommit'] == fixture_head
            text_observations.append((stdout, sql, state.replace(indexed_at.encode(), b'<clock>'),
                                      tuple(path.stat().st_mode & 0o777 for path in (database, v3))))
            database.unlink()
            v3.unlink()
            require_pristine()
        assert text_observations[0] == text_observations[1]
    finally:
        if args.linux_arm64_flat_ordinary_forward:
            for path in (database, v3):
                path.unlink(missing_ok=True)
if linux_arm_flat_test:
    assert verify_arm64_reference() == arm64_receipt_digest
(evidence / 'receipt.json').write_text(json.dumps({
    **({'linuxArm64InstalledFlatTestRecordMatchesBun': True,
        'linuxArm64PrebuildReceiptSha256': arm64_receipt_digest,
        'linuxArm64LatePartialSQLiteMatchesIndexedGeneration': True} if linux_arm_flat_test else {}),
    **({'ordinaryTsExtrasTextRecordMatchesBun': True}
       if args.flat_test_ordinary or args.linux_arm64_flat_ordinary_forward else {}),
    **({'linuxArm64OrdinaryForward': arm64_forward_receipt} if args.linux_arm64_flat_ordinary_forward else {}),
    **({'seededTsExtrasRepeatMatchesBun': True, 'repeatSqliteBusyPreservedCheckpoint': True}
       if args.flat_test_repeat else {}),
    **({'linuxFlatStatusAndHealthMatchBun': True, 'linuxFlatReadRefusesMissingProof': True,
        'linuxFlatReadRefusesAlteredVerdict': True} if args.recorded_linux_flat_reader else {}),
    'fixtureHead': fixture_head,
    'verdict': stock['verification']['report']['verdict'],
    'stockV3Sha256': hashlib.sha256((reference / 'stock-v3.json').read_bytes()).hexdigest(),
    'nativeV3Sha256': hashlib.sha256(actual_v3).hexdigest(),
    **({'missingWorkerRefusedBeforeWrite': True, 'alteredWorkerRefusedBeforeWrite': True}
       if not args.quickjs_precedence else {}),
    **({'existingIndexPreserved': True} if not args.quickjs_precedence else {}),
    **({'ordinaryQuickJsPrecedenceWithoutV8Worker': True, 'fixtureRestored': True}
       if args.quickjs_precedence else {
           'ordinaryClosedV8RecordMatchesBun': True, 'fixtureRestored': True,
           'selectedProof': closed_auto, 'unselectedProofMayBeAbsent': True,
           'missingSelectedProofRefusedBeforeWrite': True,
           'alteredSelectedProofRefusedBeforeWrite': True,
           'wrongExplicitProofRefusedBeforeWrite': True,
       } if closed_auto else {'closedClaimlessRecordMatchesBun': True, 'fixtureRestored': True,
        'missingClosedClaimlessProofRefusedBeforeWrite': True, 'alteredClosedClaimlessProofRefusedBeforeWrite': True}
       if closed_claimless else {'closedDirectTypesRecordMatchesBun': True, 'fixtureRestored': True,
                                 'missingClosedDirectTypesProofRefusedBeforeWrite': True,
                                 'alteredClosedDirectTypesProofRefusedBeforeWrite': True}
       if closed_direct_types else {
           'installedZodRecordMatchesBun': True, 'fixtureRestored': True,
           'missingInstalledZodLedgerRefusedBeforeWrite': True,
           'alteredInstalledZodLedgerRefusedBeforeWrite': True,
           'missingInstalledZodProofRefusedBeforeWrite': True,
           'alteredInstalledZodProofRefusedBeforeWrite': True,
           'lateDependencyDriftRefusedBeforeSQLitePublication': True,
           'lateDependencyDriftPreservedSQLiteWithoutV3': True,
       } if installed_zod else {
           ('flatTestCoverageRecordMatchesBun' if args.flat_test_coverage else 'flatDependencyRecordMatchesBun'): True,
           'fixtureRestored': True,
           **({'ordinaryFlatDependencyRecordMatchesBun': True,
               'ordinaryFlatSelectionRefusedUnavailableWorker': True,
               'rawRootAliasRefusedBeforeWrite': True,
               'sqlWithIgnoredDependenciesReachedSqlProducer': True} if args.flat_ordinary else {}),
           ('missingFlatTestCoverageProofRefusedBeforeWrite' if args.flat_test_coverage else
            'missingFlatDependencyProofRefusedBeforeWrite'): True,
           ('alteredFlatTestCoverageProofRefusedBeforeWrite' if args.flat_test_coverage else
            'alteredFlatDependencyProofRefusedBeforeWrite'): True,
           'lateDependencyDriftRefusedBeforeSQLitePublication': True,
           'lateDependencyDriftPreservedSQLiteWithoutV3': True,
       } if flat_dependency else {'ordinaryRecordMatchesBun': True}),
    'featureOffWitnessExercised': bool(feature_off),
    **({'fullRecordedStatusMatchesBun': True, 'fullRecordedIndexHealthMatchesBun': True,
        'userTaskAndContextRowsPreservedDuringReads': True} if recorded_read else {}),
    **({'lateSemanticInputRefusedAfterIndexReadback': True}
       if args.recorded_reader_phase_test else {}),
    **({'inheritedTypeScriptPackageConfigurationRecordMatchesBun': True} if args.flat_test_inherited else {}),
    **({'fullTsExtrasRecordMatchesBun': True,
        ('ordinaryTsExtrasRecordMatchesBun' if args.flat_test_ordinary else
         'pinnedOrdinaryTsExtrasRecordMatchesBun' if linux_arm_flat_test else
         'ordinaryTsExtrasScopeRefusalPreserved'): True,
        **({'pinnedOrdinaryTsExtrasWorkerRequiredBeforeWrite': True} if linux_arm_flat_test else {}),
        'presentDistributionNamespaceRefusedBeforeWrite': True} if args.flat_test_ts_extras else {}),
    **({'linuxX64FlatClaimVerdict': args.linux_x64_flat_verdict} if linux_flat else {}),
    **({'ordinaryScopeRefusalWithAndWithoutV8Worker': True}
       if linux_flat and args.installed_cli_alias and not linux_flat_ordinary else {}),
    **({'linuxX64OrdinarySelectedAssetsRequiredBeforeWrite': True} if linux_flat_ordinary else {}),
    **({'linuxX64ExplicitTsExtrasRecordMatchesBun': True} if linux_flat_explicit_also else {}),
    **({'darwinSuspendedPackageExercised': True} if args.darwin_suspended and not args.quickjs_precedence else {}),
    **({'installedNpmAliasExercised': True} if args.installed_cli_alias else {}),
    **({'embeddedNpmAliasExercised': True} if args.embedded_node else {}),
    **({'selectorNpmAliasExercised': True} if args.selector_node else {}),
    **({'ompCachedCliExercised': True} if args.omp_cache_cli else {}),
    **({'fixtureRestored': True} if dependency_free and (args.omp_cache_cli or args.selector_node) else {}),
    **({'missingClaimProofRefusedBeforeWrite': True, 'alteredClaimProofRefusedBeforeWrite': True} if dependency_free else {}),
}) + '\n')
