from pathlib import Path
import hashlib, json, os, re, shutil, stat, struct, subprocess, sys, tempfile, time

assert os.name == 'nt'
scratch = Path(__file__).resolve().parent
assert len(sys.argv) in (11, 12)
checkout, frozen, fixture, compiler, bun, git, exe, evidence, assets, launcher = [
    Path(argument).resolve(strict=True) for argument in sys.argv[1:11]
]
coverage_frozen = Path(sys.argv[11]).resolve(strict=True) if len(sys.argv) == 12 else None
assert coverage_frozen is None or os.environ.get('SEMCTX_WINDOWS_PHYSICAL_FLAT_WITNESS') == '1'
assert fixture.drive and fixture.is_dir() and not str(fixture).startswith(chr(92))
assert evidence.is_dir() and not (evidence/'receipt.json').exists()
assert not (evidence/'bun.stdout').exists() and not (evidence/'native.stdout').exists()
assert not (fixture/'node_modules').exists()

def digest(content):
    return hashlib.sha256(content).hexdigest()

def stage(name, argv, *, cwd, stdin=None, env=None, timeout=60, expected=0, keep_output=True):
    start=time.monotonic()
    proc=subprocess.run([str(x) for x in argv],cwd=cwd,input=stdin,env=env,capture_output=True,timeout=timeout)
    wall=time.monotonic()-start
    if keep_output: (evidence/(name+'.stdout')).write_bytes(proc.stdout)
    (evidence/(name+'.stderr')).write_bytes(proc.stderr)
    (evidence/(name+'.exit')).write_text(str(proc.returncode)+'\n')
    assert proc.returncode==expected,(name,proc.returncode,proc.stderr[:500])
    return proc,wall

def snapshot(root, byte_limit=16*1024*1024):
    entries={}
    total=0
    pending=[root]
    while pending:
        path=pending.pop()
        assert len(entries)<4096
        metadata=path.lstat()
        assert not getattr(metadata,'st_file_attributes',0)&0x400, path
        value=metadata.st_mode
        if stat.S_ISREG(metadata.st_mode):
            total+=metadata.st_size
            assert total<byte_limit, path
            value=(metadata.st_mode,digest(path.read_bytes()))
        else:
            assert stat.S_ISDIR(metadata.st_mode), path
            pending.extend(path.iterdir())
        entries[path.relative_to(root).as_posix()]=value
    return entries

expected_compiler='3ae902c92cc44dace175c0e69e13a4b0899f6983c6121d76b9ab8dd5795e7675'
assert digest(compiler.read_bytes())==expected_compiler
assert digest((frozen/'typescript.js').read_bytes())==expected_compiler
producer_rows = (checkout/'rust/legacy-typescript-preview/producer-inputs').read_text(encoding='ascii').splitlines()
producer_pins = {name: checksum for checksum, name in (row.split(' ') for row in producer_rows)}
assert len(producer_rows) == 3 and set(producer_pins) == {'analyzer.js', 'sdk.json', 'typescript.js'}
assert digest((frozen/'analyzer.js').read_bytes()) == producer_pins['analyzer.js']
assert digest((frozen/'sdk.json').read_bytes())=='93ed51ef63177ec3469656890b6d8788280dd5022473db4a86c53d95e3d21fdc'
payload=exe.read_bytes()
assert payload[:2]==b'MZ'
offset=struct.unpack_from('<I',payload,60)[0]
assert payload[offset:offset+4]==b'PE\x00\x00' and struct.unpack_from('<H',payload,offset+4)[0]==0x8664
binary_digest=digest(payload)
del payload
overlay_pin=digest((scratch/'inventory.json').read_bytes().rstrip(b'\n'))
direct_types_pin=digest((scratch/'driver/direct-types-profile.json').read_bytes())
assert direct_types_pin != overlay_pin
timestamp='2026-12-03T14:51:28.238Z'
before=snapshot(fixture)
env=dict(os.environ,BUN_RUNTIME_TRANSPILER_CACHE_PATH='0',SEMCTX_REFERENCE_ROOT=str(checkout),
         SEMCTX_REFERENCE_COMPILER=str(compiler),SEMCTX_TS_OVERLAY_REALPATH='1',SEMCTX_FIXTURE_GIT=str(git))
declarations,_=stage('vendor-bun',[sys.executable,scratch/'overlay.py','--declarations'],cwd=scratch,env=env,keep_output=False)
ref,reference_time=stage('bun',[bun,'--no-install','--preload',scratch/'virtual-system.windows.ts',
                              scratch/'reference.windows.ts',fixture,timestamp],cwd=fixture,stdin=declarations.stdout,env=env)
assert snapshot(fixture)==before
ref_trace=json.loads(ref.stderr)
expected_reads=json.loads((scratch/'expected-read-paths.json').read_text())
assert ref_trace['version']=='5.9.3' and ref_trace['unsupported']==[] and len(expected_reads)==463
assert ref_trace['accessed']==expected_reads
overlay,_=stage('vendor-rust',[sys.executable,scratch/'overlay.py','--rust'],cwd=scratch,env=env,keep_output=False)
capture,_=stage('closed-capture',[sys.executable,scratch/'fixture.windows.py',fixture,checkout,frozen],
                cwd=scratch,stdin=overlay.stdout,env=env,keep_output=False)
with tempfile.TemporaryDirectory(dir=evidence) as directory:
    work=Path(directory)
    empty=work/'empty-path'
    empty.mkdir()
    temp=work/'temp'
    temp.mkdir()
    candidate_env={k:os.environ[k] for k in ('SystemRoot','SystemDrive') if k in os.environ}
    assert 'SystemRoot' in candidate_env
    candidate_env.update(PATH=str(empty),TEMP=str(temp),TMP=str(temp),SEMCTX_DIAGNOSTIC_ICU='1')
    assert not list(empty.iterdir())
    control,_=stage('locale-on',[exe,'--probe-locale'],cwd=work,env=candidate_env)
    assert json.loads(control.stdout)=={'localeCompare':-1}
    without_icu={**candidate_env,'SEMCTX_DIAGNOSTIC_ICU':'0'}
    refusal,_=stage('locale-off',[exe,'--probe-locale'],cwd=work,env=without_icu,expected=1)
    assert b'Icu error' in refusal.stdout + refusal.stderr
    modified=json.loads(capture.stdout)
    key="node_modules/@sindresorhus/tsconfig/tsconfig.json"
    original=modified['overlay']['contents'][key]
    assert original
    modified['overlay']['contents'][key]=('#' if original[0]!='#' else '*')+original[1:]
    invalid,_=stage('altered-content',[exe,assets,overlay_pin,fixture,frozen],cwd=work,
                    stdin=json.dumps(modified,separators=(',',':'),ensure_ascii=False).encode(),env=candidate_env,expected=1)
    assert not invalid.stdout and b'wrong dependency content' in invalid.stderr
    del modified
    native,wall=stage('native',[exe,assets,overlay_pin,fixture,frozen],cwd=work,
                     stdin=capture.stdout,env=candidate_env)
    assert sorted(x.name for x in work.iterdir())==['empty-path','temp']
    assert snapshot(fixture)==before
    assert native.stdout==ref.stdout
    native_trace=json.loads(native.stderr)
    assert native_trace['engine']=='12.4.254.13'
    assert native_trace['reads']==ref_trace['accessed']
    package = work/'package'
    libexec = package/'libexec'
    libexec.mkdir(parents=True)
    package_member = libexec/'v8-overlay.exe'
    shutil.copyfile(exe, package_member)
    assert digest(package_member.read_bytes()) == binary_digest
    argv = [launcher, package_member, exe.stat().st_size, binary_digest, assets, fixture, frozen, overlay_pin]
    retained, retained_wall = stage('retained-native', argv, cwd=work, stdin=capture.stdout, env=candidate_env)
    assert retained.stdout == native.stdout == ref.stdout
    retained_trace = json.loads(retained.stderr)
    assert retained_trace['engine'] == native_trace['engine'] and retained_trace['reads'] == expected_reads

    capture_env = {**candidate_env, 'PATH': str(git.parent), 'SEMCTX_WINDOWS_CAPTURE_DTO': '1'}
    rust_capture, rust_capture_wall = stage('rust-retained-capture', argv, cwd=work,
                                           stdin=capture.stdout, env=capture_env)
    assert rust_capture.stdout == retained.stdout == ref.stdout
    rust_trace = json.loads(rust_capture.stderr)
    assert rust_trace['engine'] == native_trace['engine'] and rust_trace['reads'] == expected_reads
    wrong_oracle = json.loads(capture.stdout)
    wrong_oracle['capture']['fixtureReads'].clear()
    invalid,_ = stage('rust-refuses-oracle', argv, cwd=work, expected=1,
                      stdin=json.dumps(wrong_oracle).encode(), env=capture_env)
    assert not invalid.stdout and b'Rust capture differs from Python oracle: fixtureReads' in invalid.stderr
    undeclared = fixture/'node_modules'
    undeclared.mkdir()
    try:
        invalid,_ = stage('rust-refuses-filesystem', argv, cwd=work, expected=1,
                          stdin=capture.stdout, env=capture_env)
        assert not invalid.stdout and b'nontracked directory material refused: node_modules' in invalid.stderr
    finally:
        undeclared.rmdir()
    assert snapshot(fixture) == before

    with package_member.open('r+b') as member:
        original = member.read(1)
        member.seek(0)
        member.write(b'X')
    try:
        invalid,_ = stage('retained-modified-member', argv, cwd=work, stdin=capture.stdout, env=candidate_env, expected=1)
        assert not invalid.stdout and b'V8 package member digest mismatch' in invalid.stderr
    finally:
        with package_member.open('r+b') as member:
            member.write(original)
    malformed = [*argv]
    malformed[1] = package_member.with_name('absent.exe')
    invalid,_ = stage('retained-absent-member', malformed, cwd=work, stdin=capture.stdout, env=candidate_env, expected=1)
    assert not invalid.stdout and invalid.stderr
    assert digest(package_member.read_bytes()) == binary_digest
    assert snapshot(fixture) == before
    assert not list(empty.iterdir()) and not list(temp.iterdir())

    direct = work/'direct-types'
    direct.mkdir()
    def direct_git(*args):
        return subprocess.run([str(git), '-c', 'maintenance.auto=false', *args], cwd=direct,
                              env={**capture_env, 'GIT_CONFIG_NOSYSTEM':'1', 'GIT_OPTIONAL_LOCKS':'0'},
                              capture_output=True, check=True).stdout
    direct_git('init', '--quiet', '--template=')
    (direct/'.git/info').mkdir(exist_ok=True)
    (direct/'.git/info/exclude').write_bytes(b'/.semctx/\n')
    (direct/'.semctx').mkdir()
    shutil.copyfile(checkout/'packages/core/src/config-defaults-v1.json', direct/'.semctx/config.json')
    source = direct/'hello-world.ts'
    direct_bytes = b'export type Scope =\n  | 1\n  | -1;\nexport type Generic<T> = { value: T };\n'
    source.write_bytes(direct_bytes)
    direct_git('-c', 'core.autocrlf=false', 'add', '--', 'hello-world.ts')
    direct_git('-c', 'user.name=Fixture', '-c', 'user.email=fixture@example.test', 'commit', '-qm', 'Direct types')
    assert direct_git('status', '--porcelain', '--untracked-files=all') == b''
    direct_before = snapshot(direct)
    direct_ref,_ = stage('direct-types-bun', [bun, '--no-install', scratch/'reference.windows.ts',
                        direct, timestamp, '--publication-direct-types'], cwd=direct, stdin=b'', env=env)
    direct_args = [launcher, package_member, exe.stat().st_size, binary_digest, assets, direct, frozen,
                   direct_types_pin]
    direct_native,_ = stage('direct-types-native', direct_args, cwd=work, stdin=b'', env=capture_env)
    assert direct_native.stdout == direct_ref.stdout
    direct_rows = json.loads(direct_native.stdout)
    assert direct_rows['claimVerdict'] == 'direct-types' and len(direct_rows['rows']['claims']) == 2
    assert json.loads(direct_native.stderr)['reads'] == []
    assert snapshot(direct) == direct_before

    rejected,_ = stage('direct-types-refuses-caller-dto', direct_args, cwd=work, stdin=b'{}',
                       env=capture_env, expected=1)
    assert not rejected.stdout and b'requires Rust-owned capture' in rejected.stderr

    with_overlay = json.loads(capture.stdout)
    with_overlay['capture']['root'] = str(direct)
    rejected,_ = stage('direct-types-refuses-overlay', [exe, assets, direct_types_pin, direct, frozen],
                       cwd=work, stdin=json.dumps(with_overlay).encode(), env=candidate_env, expected=1)
    assert not rejected.stdout and b'unexpected overlay in Windows direct-type request' in rejected.stderr

    no_overlay = json.dumps({'capture':with_overlay['capture']}).encode()
    rejected,_ = stage('direct-types-refuses-other-pin', [exe, assets, '0'*64, direct, frozen],
                       cwd=work, stdin=no_overlay, env=candidate_env, expected=1)
    assert not rejected.stdout and b'missing archive metadata' in rejected.stderr
    assert snapshot(direct) == direct_before
    source.write_bytes(direct_bytes + b'// uncommitted\n')
    changed = snapshot(direct)
    rejected,_ = stage('direct-types-refuses-changed-source', direct_args, cwd=work, stdin=b'',
                       env=capture_env, expected=1)
    assert not rejected.stdout and b'expected exact Windows V8 direct-type source' in rejected.stderr
    assert snapshot(direct) == changed
    source.write_bytes(direct_bytes)
    assert snapshot(direct) == direct_before
    assert snapshot(fixture) == before
    assert not list(empty.iterdir()) and not list(temp.iterdir())

if os.environ.get('SEMCTX_WINDOWS_PHYSICAL_FLAT_WITNESS') == '1':
    physical_metadata = (scratch/'inventory.json').read_bytes().rstrip(b'\n')
    physical_env = {**capture_env, 'SEMCTX_WINDOWS_PHYSICAL_FLAT': '1'}
    with tempfile.TemporaryDirectory(dir=evidence) as physical_directory:
        physical_work = Path(physical_directory)
        physical_tmp = physical_work/'temp'
        physical_tmp.mkdir()
        physical_env.update(TEMP=str(physical_tmp), TMP=str(physical_tmp))
        physical_package = physical_work/'package/libexec/v8-overlay.exe'
        physical_package.parent.mkdir(parents=True)
        shutil.copyfile(exe, physical_package)
        physical_argv = [launcher, physical_package, exe.stat().st_size, binary_digest,
                         assets, fixture, frozen, overlay_pin]
        tree = fixture/'node_modules'
        def refuse_physical(name, reason, byte_limit=64*1024*1024):
            observed = snapshot(fixture, byte_limit)
            rejected,_ = stage(name, physical_argv, cwd=physical_work, expected=1,
                               stdin=physical_metadata, env=physical_env)
            assert not rejected.stdout and reason in rejected.stderr
            assert snapshot(fixture, byte_limit) == observed

        refuse_physical('physical-absent', b'dependency directory refused: node_modules')
        tree.write_bytes(b'ordinary leaf')
        try:
            refuse_physical('physical-wrong-root-type', b'nonordinary boundary directory: node_modules')
        finally:
            tree.unlink()
        stage('physical-materialize', [sys.executable,scratch/'overlay.py','--materialize',fixture],
              cwd=scratch, env=env)
        seeded = snapshot(fixture, 64*1024*1024)
        physical_reference,_ = stage('physical-bun', [bun,'--no-install',
              scratch/'reference.windows.ts',fixture,timestamp], cwd=fixture, env=env)
        assert snapshot(fixture, 64*1024*1024) == seeded
        observed_reference,_ = stage('physical-bun-probes', [bun,'--no-install','--preload',
              scratch/'physical-system.windows.ts',scratch/'reference.windows.ts',fixture,timestamp],
              cwd=fixture, env=env)
        assert observed_reference.stdout == physical_reference.stdout
        assert snapshot(fixture, 64*1024*1024) == seeded
        reference_trace = json.loads(observed_reference.stderr)
        assert reference_trace['version'] == '5.9.3'
        physical_native,_ = stage('physical-native', physical_argv, cwd=physical_work,
                                  stdin=physical_metadata, env=physical_env)
        physical_trace = json.loads(physical_native.stderr)
        observation = physical_trace['windowsPhysicalFlatReadObservation']
        assert physical_native.stdout == physical_reference.stdout
        assert observation['stdoutSha256'] == digest(physical_native.stdout)
        assert re.fullmatch('[a-f0-9]{64}', observation['requestSha256'])
        assert physical_trace['reads'] == expected_reads
        reference_probes = reference_trace['probes']
        native_probes = observation['probes']
        expected_operations = {'readFile', 'fileExists', 'directoryExists', 'realpath'}
        assert {item[0] for item in reference_probes} == expected_operations
        assert {item[0] for item in native_probes} == expected_operations
        def encoded_probes(items):
            result = {json.dumps(item,separators=(',',':'),ensure_ascii=False) for item in items}
            assert len(result) == len(items) and len(result) <= 16384
            return result
        bun_probes = encoded_probes(reference_probes)
        rust_probes = encoded_probes(native_probes)
        assert bun_probes == rust_probes, (
            'physical compiler probe mismatch',
            len(bun_probes-rust_probes), sorted(bun_probes-rust_probes)[:8],
            len(rust_probes-bun_probes), sorted(rust_probes-bun_probes)[:8],
        )
        assert snapshot(fixture, 64*1024*1024) == seeded
        if coverage_frozen is not None:
            coverage_argv = [*physical_argv[:-2], coverage_frozen, overlay_pin]
            verified, _ = stage(
                'physical-test-coverage', coverage_argv, cwd=physical_work, stdin=physical_metadata,
                env={**physical_env, 'SEMCTX_WINDOWS_PHYSICAL_FLAT_TEST_COVERAGE': '1'},
            )
            coverage_trace = json.loads(verified.stderr)
            proof = coverage_trace['flatTestCoverageProof']
            observed = json.loads(verified.stdout)
            assert observed.pop('claimVerdict') == 'direct-types'
            stock_dto, _ = stage(
                'physical-test-coverage-bun', [bun, '--no-install', scratch/'reference.windows.ts', fixture, timestamp],
                cwd=fixture, env={**env, 'SEMCTX_MUSL_TS_PUBLICATION_DTO': '1'},
            )
            assert observed == json.loads(stock_dto.stdout)
            assert proof['verdict'] == 'direct-types-with-zero-test-coverage'
            assert proof['requestSha256'] == coverage_trace['windowsPhysicalFlatReadObservation']['requestSha256']
            assert proof['stdoutSha256'] == digest(verified.stdout)
            assert proof['ledgerSha256'] == overlay_pin
            assert proof['proofModuleSha256'] == (scratch/'driver/flat-test-coverage.sha256').read_text().strip()
            assert proof['configurations'] == {
                path: digest((fixture/path).read_bytes()) for path in ('tsconfig.json', 'test/tsconfig.json')
            }
            assert 0 < len(proof['calls']) <= 4096 and len(proof['reads']) == len(set(proof['reads']))
            assert {'node_modules/@sindresorhus/tsconfig/package.json',
                    'node_modules/@sindresorhus/tsconfig/tsconfig.json'} <= set(proof['reads'])
            assert coverage_trace['reads'] == physical_trace['reads']
            assert encoded_probes(coverage_trace['windowsPhysicalFlatReadObservation']['probes']) == rust_probes

            raw = json.loads(capture.stdout)
            raw['physicalFlat'] = raw['physicalFlatTestCoverage'] = True
            raw_argv = [physical_package, assets, overlay_pin, fixture, coverage_frozen]
            raw_env = {**physical_env, 'PATH': ''}
            raw_positive, _ = stage('physical-proof-input-control', raw_argv, cwd=physical_work,
                                    stdin=json.dumps(raw).encode(), env=raw_env)
            assert raw_positive.stdout == verified.stdout
            raw['physicalFlatTestCoverage'] = 'true'
            invalid, _ = stage('physical-proof-wrong-mode-literal', raw_argv, cwd=physical_work,
                               stdin=json.dumps(raw).encode(), env=raw_env, expected=1)
            assert not invalid.stdout and b'invalid Windows physical dependency coverage mode' in invalid.stderr
            raw['physicalFlatTestCoverage'] = True
            proof_file = coverage_frozen/'flat-test-coverage.js'
            original_proof = proof_file.read_bytes()
            try:
                wrong = bytes([original_proof[0] ^ 1]) + original_proof[1:]
                proof_file.write_bytes(wrong)
                invalid, _ = stage('physical-proof-wrong-module', raw_argv, cwd=physical_work,
                                   stdin=json.dumps(raw).encode(), env=raw_env, expected=1)
                assert not invalid.stdout and b'wrong producer asset flat-test-coverage.js' in invalid.stderr
            finally:
                proof_file.write_bytes(original_proof)
            assert digest(proof_file.read_bytes()) == proof['proofModuleSha256']
            test = next(file for file in raw['capture']['files'] if file['relPath'] == 'test/array-at.ts')
            clean_import = test['content']
            assert clean_import.count('../source/index.js') == 1
            test['content'] = clean_import.replace('../source/index.js', '../source/array-at.js')
            invalid, _ = stage('physical-proof-direct-import-refused', raw_argv, cwd=physical_work,
                               stdin=json.dumps(raw).encode(), env=raw_env, expected=1)
            assert not invalid.stdout and b'retained TypeScript test coverage proof refused' in invalid.stderr
            test['content'] = clean_import
            outside = str(fixture.with_name(fixture.name + '-other')/'.editorconfig')
            inventory = raw['capture']['repositoryInventory']
            slot = inventory.index(str(fixture/'.editorconfig'))
            previous = inventory[slot]
            inventory[slot] = outside
            invalid, _ = stage('physical-capture-sibling-path-refused', raw_argv, cwd=physical_work,
                               stdin=json.dumps(raw).encode(), env=raw_env, expected=1)
            assert not invalid.stdout and b'Incomplete enumerated repository source capture' in invalid.stderr
            inventory[slot] = previous
            assert snapshot(fixture, 64*1024*1024) == seeded
            (evidence/'physical-flat-test-coverage-receipt.json').write_text(json.dumps({
                'platform': 'Windows x64', 'nativeStdoutSha256': digest(verified.stdout),
                'stockBunStdoutSha256': digest(stock_dto.stdout), 'workerSha256': binary_digest,
                'proof': proof, 'directImportRefused': True, 'siblingPathRefused': True,
                'wrongModeLiteralRefused': True, 'wrongProofModuleRefused': True,
                'fixtureMutations': False,
            }, indent=2)+'\n')
        material = fixture/key
        original_material = material.read_bytes()
        assert original_material and original_material[:1] != b'X'
        material.write_bytes(b'X' + original_material[1:])
        try:
            refuse_physical('physical-altered-member', b'dependency bytes differ:')
        finally:
            material.write_bytes(original_material)
        assert snapshot(fixture, 64*1024*1024) == seeded
        assert not list(physical_tmp.iterdir())
        (evidence/'physical-flat-receipt.json').write_text(json.dumps({
            'platform': 'Windows x64', 'nativeStdoutSha256': digest(physical_native.stdout),
            'stockBunStdoutSha256': digest(physical_reference.stdout), 'inventorySha256': overlay_pin,
            'readPaths': len(physical_trace['reads']), 'probeEntries': len(rust_probes),
            'probeTriplesSha256': digest(('\n'.join(sorted(rust_probes))+'\n').encode('utf-8')),
            'fixtureMutations': False,
        }, indent=2)+'\n')

receipt={
 'platform':'Windows x64','engine':native_trace['engine'],'compiler':'5.9.3','readPaths':len(native_trace['reads']),
 'nativeStdoutSha256':digest(native.stdout),'referenceStdoutSha256':digest(ref.stdout),
 'sourceDigest':overlay_pin,'peSha256':binary_digest,'emptyPath':True,'byteParity':True,'fixtureMutations':False,
 'nativeWallSeconds':wall,'referenceWallSeconds':reference_time,'runtimeElapsedMs':native_trace['elapsedMs'],
 'retainedLauncherSha256':digest(launcher.read_bytes()),'retainedStdoutSha256':digest(retained.stdout),
 'retainedWorkerWallSeconds':retained_wall,
 'rustCaptureWallSeconds':rust_capture_wall,'rustCaptureParity':True,
 'directTypesStdoutSha256':digest(direct_native.stdout),'directTypesRustCaptureParity':True
}
(evidence/'receipt.json').write_text(json.dumps(receipt,indent=2)+'\n')
print(json.dumps(receipt))
