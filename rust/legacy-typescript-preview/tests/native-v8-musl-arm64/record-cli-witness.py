from contextlib import closing
from datetime import datetime
import hashlib
import json
from pathlib import Path
import re
import shutil
import sqlite3
import subprocess
import sys

bundle, fixture, reference, evidence = [Path(arg).resolve(strict=True) for arg in sys.argv[1:]]
workspace = fixture / '.semctx'
database = workspace / 'semctx.db'
v3 = workspace / 'verification-state.json'
worker = bundle / 'libexec/v8-overlay'
original_worker = worker.with_name('v8-overlay-retained')
git = Path(shutil.which('git')).resolve()
tools = evidence / 'git-only'
tools.mkdir()
(tools / 'git').symlink_to(git)
env = {'PATH': str(tools), 'LC_ALL': 'C', 'TZ': 'UTC', 'HOME': str(evidence)}

def invoke(name, expected):
    result = subprocess.run(
        [bundle / 'semctx', 'index', '--record', '--json', '--legacy-typescript-v8-record-preview'],
        cwd=fixture, env=env, capture_output=True, timeout=90,
    )
    for extension, content in [('stdout', result.stdout), ('stderr', result.stderr),
                               ('exit', f'{result.returncode}\n'.encode())]:
        (evidence / f'{name}.{extension}').write_bytes(content)
    assert result.returncode == expected, (name, result.returncode)
    return result

def require_pristine():
    assert sorted(path.name for path in workspace.iterdir()) == ['config.json']

require_pristine()
config = (workspace / 'config.json').read_bytes()
worker.rename(original_worker)
try:
    missing = invoke('missing-worker', 1)
    assert missing.stdout == b'' and missing.stderr
    require_pristine()
    try:
        with worker.open('xb') as altered:
            altered.truncate(original_worker.stat().st_size)
        worker.chmod(0o555)
        wrong = invoke('altered-worker', 1)
        assert wrong.stdout == b'' and b'V8 package member digest mismatch' in wrong.stderr
        require_pristine()
    finally:
        if worker.exists():
            worker.unlink()
finally:
    original_worker.rename(worker)

stock = json.loads((reference / 'stock-index.stdout').read_bytes())
expected_exit = int((reference / 'stock-index.exit').read_text())
native = invoke('record', expected_exit)
assert native.stderr == (reference / 'stock-index.stderr').read_bytes()
assert sorted(path.name for path in workspace.iterdir()) == ['config.json', 'semctx.db', 'verification-state.json']
assert (workspace / 'config.json').read_bytes() == config
assert not subprocess.check_output(
    [git, '--no-optional-locks', 'status', '--porcelain=v1', '-z', '--untracked-files=all'], cwd=fixture, env=env,
)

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

actual_db = sqlite_observation(database)
actual_v3 = v3.read_bytes()
(evidence / 'record-sqlite.json').write_text(json.dumps(actual_db) + '\n')
(evidence / 'record-v3.json').write_bytes(actual_v3)
assert comparison(json.loads(native.stdout), actual_db, actual_v3) == comparison(
    stock, json.loads((reference / 'stock-sqlite.json').read_bytes()), (reference / 'stock-v3.json').read_bytes()
)
(evidence / 'receipt.json').write_text(json.dumps({
    'fixtureHead': json.loads((reference / 'receipt.json').read_bytes())['fixtureHead'],
    'verdict': stock['verification']['report']['verdict'],
    'stockV3Sha256': hashlib.sha256((reference / 'stock-v3.json').read_bytes()).hexdigest(),
    'nativeV3Sha256': hashlib.sha256(actual_v3).hexdigest(),
    'missingWorkerRefusedBeforeWrite': True,
    'alteredWorkerRefusedBeforeWrite': True,
}) + '\n')
