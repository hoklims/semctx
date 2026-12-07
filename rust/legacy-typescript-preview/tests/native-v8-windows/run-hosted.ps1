param(
    [Parameter(Mandatory=$true)][string]$Checkout,
    [Parameter(Mandatory=$true)][string]$FrozenInputs,
    [Parameter(Mandatory=$true)][string]$Attempt,
    [string]$ProductSourceHead,
    [switch]$CaptureLinkReceipt
)
$ErrorActionPreference = 'Stop'
if ($CaptureLinkReceipt -and $ProductSourceHead) { throw 'Windows V8 linker receipt requires the diagnostic lane' }
if ($env:SEMCTX_WINDOWS_PHYSICAL_TOPOLOGY_WITNESS -eq '1' -and
    ($ProductSourceHead -or $env:SEMCTX_WINDOWS_PHYSICAL_FLAT_WITNESS -ne '1')) {
    throw 'Physical TypeScript topology requires the retained physical diagnostic lane'
}
if ($env:SEMCTX_WINDOWS_PHYSICAL_FLAT_TEST_RECORD_WITNESS -eq '1') {
    if ($ProductSourceHead) { throw 'Physical TypeScript first record requires the diagnostic package lane' }
    if ($env:SEMCTX_WINDOWS_PHYSICAL_FLAT_WITNESS -ne '1' -or
        $env:SEMCTX_WINDOWS_PHYSICAL_FLAT_TEST_COVERAGE_WITNESS -ne '1') {
        throw 'Physical TypeScript first record requires the same-attempt test-coverage proof'
    }
}
if ($env:RUNNER_OS -ne 'Windows' -or $env:RUNNER_ARCH -ne 'X64') { throw 'Expected native Windows x64 hosted runner' }
if (Test-Path -LiteralPath $Attempt) { throw 'Expected a new diagnostic attempt directory' }
$null = New-Item -ItemType Directory -Path $Attempt
$Evidence = Join-Path $Attempt 'evidence'
$null = New-Item -ItemType Directory -Path $Evidence
$Probe = Join-Path $Attempt 'probe'
Copy-Item -Recurse -LiteralPath $PSScriptRoot -Destination $Probe
$CoverageDriver = Join-Path $Checkout 'rust/legacy-typescript-preview/tests/native-v8-musl-arm64/driver'
Copy-Item -LiteralPath (Join-Path $CoverageDriver 'flat-test-coverage.sha256') -Destination (Join-Path $Probe 'driver/flat-test-coverage.sha256')
$Git = (Get-Command git.exe -CommandType Application | Select-Object -First 1).Path
$Bun = (Get-Command bun.exe -CommandType Application | Select-Object -First 1).Path
$Python = (Get-Command python.exe -CommandType Application | Select-Object -First 1).Path
$Fixture = Join-Path $Attempt 'ts-extras'
$Assets = Join-Path $Attempt 'closed-host-assets'
$DriverWork = Join-Path $Attempt 'native-build'
$Expected = '3ad702542b620506aef816470dda55973d222e3d'
$Producer = Join-Path $Checkout 'rust/legacy-typescript-preview'
$NoticePin = Get-Content -Raw (Join-Path $Probe 'notice-sources.json') | ConvertFrom-Json
if ($NoticePin.scope -cne 'partial-worker-source-notices') { throw 'Unexpected notice scope' }
$NoticeDirectory = Join-Path $Probe 'notices'
$Names = @($NoticePin.files | ForEach-Object { $_.file } | Sort-Object)
$Files = @(Get-ChildItem -LiteralPath $NoticeDirectory -Force | Where-Object { $_.Name -cne '.gitattributes' } | ForEach-Object { $_.Name } | Sort-Object)
if (($Names -join ',') -cne ($Files -join ',')) { throw 'Unexpected notice inventory' }
$NoticeEvidence = Join-Path $Evidence 'notices'
$null = New-Item -ItemType Directory -Path $NoticeEvidence
foreach ($Notice in $NoticePin.files) {
    $Path = Join-Path $NoticeDirectory $Notice.file
    if ((Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash.ToLowerInvariant() -ne $Notice.sha256) { throw 'Pinned notice mismatch' }
    Copy-Item -LiteralPath $Path -Destination $NoticeEvidence
}
Copy-Item -LiteralPath (Join-Path $Probe 'notice-sources.json') -Destination $Evidence
Copy-Item -LiteralPath (Join-Path $Probe 'release-pin.json') -Destination $Evidence
& $Git -c maintenance.auto=false init -q --template= $Fixture
if ($LASTEXITCODE -ne 0) { throw 'Cannot initialize fixture' }
& $Git -C $Fixture -c maintenance.auto=false -c transfer.fsckObjects=true fetch --no-tags https://github.com/sindresorhus/ts-extras.git $Expected
if ($LASTEXITCODE -ne 0) { throw 'Cannot fetch pinned fixture' }
& $Git -C $Fixture -c maintenance.auto=false -c core.autocrlf=false checkout --detach --quiet FETCH_HEAD
if ($LASTEXITCODE -ne 0 -or (& $Git -C $Fixture rev-parse --verify HEAD) -ne $Expected) { throw 'Wrong fixture commit' }
$Workspace = Join-Path $Fixture '.semctx'
$null = New-Item -ItemType Directory -Path $Workspace
Copy-Item -LiteralPath (Join-Path $Checkout 'packages/core/src/config-defaults-v1.json') -Destination (Join-Path $Workspace 'config.json')
$GitInfo = Join-Path $Fixture '.git/info'
if (!(Test-Path -LiteralPath $GitInfo)) { $null = New-Item -ItemType Directory -Path $GitInfo }
[System.IO.File]::AppendAllText((Join-Path $GitInfo 'exclude'),"`n.semctx/`n")
& $Python (Join-Path $Probe 'overlay.py') --acquire
if ($LASTEXITCODE -ne 0) { throw 'Pinned dependency inventory unavailable' }
& $Python (Join-Path $Probe 'prepare-host-assets.py') $Producer $Assets
if ($LASTEXITCODE -ne 0) { throw 'Cannot construct closed host assets' }
$Compiler = (& $Bun -e 'console.log(Bun.resolveSync("typescript", process.argv.at(-1)))' (Join-Path $Checkout 'packages/ts-analyzer/src'))
if ($LASTEXITCODE -ne 0 -or !(Test-Path -LiteralPath $Compiler -PathType Leaf)) { throw 'Cannot resolve pinned Bun reference compiler' }
$LauncherTarget = Join-Path $env:RUNNER_TEMP 'semctx-windows-typescript-observation-target'
& cargo test --locked --offline --release --manifest-path (Join-Path $Producer 'Cargo.toml') --target x86_64-pc-windows-msvc --target-dir $LauncherTarget --features windows-v8-capture-witness --lib admits_the_retained_v8_root_document_without_case_aliases
if ($LASTEXITCODE -ne 0) { throw 'Windows retained V8 inventory test failed' }
if ($env:SEMCTX_WINDOWS_PHYSICAL_FLAT_WITNESS -eq '1') {
    & cargo test --locked --offline --release --manifest-path (Join-Path $Producer 'Cargo.toml') --target x86_64-pc-windows-msvc --target-dir $LauncherTarget --features windows-v8-capture-witness --lib retained_member_cannot_be_renamed_and_new_names_invalidate_capture
    if ($LASTEXITCODE -ne 0) { throw 'Windows retained physical dependency inventory test failed' }
}
& cargo build --locked --offline --release --manifest-path (Join-Path $Producer 'Cargo.toml') --target x86_64-pc-windows-msvc --target-dir $LauncherTarget --features windows-v8-capture-witness --example windows-retained-v8-launcher
if ($LASTEXITCODE -ne 0) { throw 'Windows retained V8 launcher unavailable' }
$Launcher = Join-Path $LauncherTarget 'x86_64-pc-windows-msvc/release/examples/windows-retained-v8-launcher.exe'
$CargoVariables = @('CARGO_HOME', 'CARGO_TARGET_DIR', 'RUSTY_V8_ARCHIVE', 'CARGO_NET_OFFLINE', 'CARGO_ENCODED_RUSTFLAGS')
$AppCargoEnvironment = @{}
foreach ($Name in $CargoVariables) {
    $AppCargoEnvironment[$Name] = [Environment]::GetEnvironmentVariable($Name, 'Process')
}
try {
    if ($CaptureLinkReceipt) {
        & (Join-Path $PSScriptRoot 'prepare-windows.ps1') -Work $DriverWork -ProducerPins (Join-Path $Producer 'producer-inputs') -CaptureLinkReceipt
    } else {
        & (Join-Path $Probe 'prepare-windows.ps1') -Work $DriverWork -ProducerPins (Join-Path $Producer 'producer-inputs')
    }
} finally {
    foreach ($Name in $CargoVariables) {
        if ($null -eq $AppCargoEnvironment[$Name]) {
            [Environment]::SetEnvironmentVariable($Name, [NullString]::Value, 'Process')
        } else {
            [Environment]::SetEnvironmentVariable($Name, $AppCargoEnvironment[$Name], 'Process')
        }
    }
}
$Candidate = Join-Path $DriverWork 'target/release/semctx-v8-diagnostic.exe'
if (!(Test-Path -LiteralPath $Candidate -PathType Leaf)) { throw 'PE unavailable' }
$VsWhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio/Installer/vswhere.exe'
$VsRoot = & $VsWhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if ($LASTEXITCODE -ne 0 -or !$VsRoot) { throw 'MSVC tools not registered' }
$Dumpbin = Get-ChildItem -LiteralPath (Join-Path $VsRoot 'VC/Tools/MSVC') -Directory | Sort-Object Name -Descending |
    ForEach-Object { Join-Path $_.FullName 'bin/Hostx64/x64/dumpbin.exe' } |
    Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
if (!$Dumpbin) { throw 'Cannot audit PE imports' }
& $Dumpbin /HEADERS /DEPENDENTS $Candidate | Set-Content -LiteralPath (Join-Path $Evidence 'pe-imports.txt')
if ($LASTEXITCODE -ne 0) { throw 'PE inspection failed' }
$Imports = Get-Content -Raw -LiteralPath (Join-Path $Evidence 'pe-imports.txt')
if ($Imports -notmatch '(?im)^\s+advapi32\.dll\s*$' -or
    $Imports -match '(?im)^\s+(?:msvcrt|msvcp[0-9]+|vcruntime[0-9_]+|ucrtbase)\.dll\s*$') { throw 'Unexpected PE imports' }
if ($CaptureLinkReceipt) {
    $LinkReceipt = Join-Path $DriverWork 'link-receipt.json'
    $LinkProof = Get-Content -Raw -LiteralPath $LinkReceipt -Encoding UTF8 | ConvertFrom-Json
    $WorkerSize = (Get-Item -LiteralPath $Candidate).Length
    $WorkerHash = (Get-FileHash -LiteralPath $Candidate -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($LinkProof.schemaVersion -ne 1 -or $LinkProof.scope -cne 'msvc-runtime-public-symbol-members' -or
        $LinkProof.target -cne 'x86_64-pc-windows-msvc' -or $LinkProof.worker.size -ne $WorkerSize -or
        $LinkProof.worker.sha256 -cne $WorkerHash) { throw 'Windows V8 linker receipt differs from observed PE' }
    [System.IO.File]::Copy($LinkReceipt, (Join-Path $Evidence 'link-receipt.json'), $false)
}
$CoverageArgs = @()
if ($env:SEMCTX_WINDOWS_PHYSICAL_FLAT_TEST_COVERAGE_WITNESS -eq '1') {
    if ($env:SEMCTX_WINDOWS_PHYSICAL_FLAT_WITNESS -ne '1') { throw 'Test coverage requires the retained physical witness' }
    $CoverageFrozen = Join-Path $Attempt 'coverage-frozen'
    $null = New-Item -ItemType Directory -Path $CoverageFrozen
    foreach ($Name in @('analyzer.js', 'typescript.js', 'sdk.json')) {
        Copy-Item -LiteralPath (Join-Path $FrozenInputs $Name) -Destination (Join-Path $CoverageFrozen $Name)
    }
    $Proof = Join-Path $CoverageFrozen 'flat-test-coverage.js'
    & $Bun build (Join-Path $CoverageDriver 'flat-test-coverage-entry.ts') --target=node --format=esm --external 'node:*' --external 'bun:*' --external typescript --minify-whitespace --outfile $Proof
    if ($LASTEXITCODE -ne 0) { throw 'Cannot prepare retained TypeScript test coverage proof' }
    $ProofPin = (Get-Content -Raw (Join-Path $CoverageDriver 'flat-test-coverage.sha256')).Trim()
    if ((Get-FileHash -LiteralPath $Proof -Algorithm SHA256).Hash.ToLowerInvariant() -cne $ProofPin) { throw 'Unexpected TypeScript test coverage proof digest' }
    $CoverageArgs = @($CoverageFrozen)
}
& $Python (Join-Path $Probe 'run.windows.py') $Checkout $FrozenInputs $Fixture $Compiler $Bun $Git $Candidate $Evidence $Assets $Launcher @CoverageArgs
if ($LASTEXITCODE -ne 0) { throw 'Resolved Windows diagnostic parity failed' }
if ($env:SEMCTX_WINDOWS_PHYSICAL_TOPOLOGY_WITNESS -eq '1') {
    $SourceArchive = Join-Path $Attempt 'topology-source.zip'
    & $Git -C $Fixture archive --format=zip --output=$SourceArchive HEAD
    if ($LASTEXITCODE -ne 0) { throw 'Cannot archive the tracked topology source' }
    $Roots = @{}
    foreach ($Variant in @('a', 'b')) {
        $Root = Join-Path $Attempt "topology-$Variant"
        & $Python -m zipfile -e $SourceArchive $Root
        if ($LASTEXITCODE -ne 0) { throw 'Cannot extract the tracked topology source' }
        [System.IO.File]::AppendAllText((Join-Path $Root 'source/array-at.ts'), "`nexport type SemctxTopology$Variant = never;`n")
        & $Git -c maintenance.auto=false init -q --template= --object-format=sha1 $Root
        if ($LASTEXITCODE -ne 0) { throw 'Cannot initialize the topology fixture' }
        & $Git -C $Root -c core.autocrlf=false add --all --force -- .
        if ($LASTEXITCODE -ne 0) { throw 'Cannot stage the topology fixture' }
        & $Git -C $Root -c core.autocrlf=false -c core.hooksPath=no-hooks -c user.name=Semctx -c user.email=semctx@example.invalid commit --quiet --no-gpg-sign -m "Topology variant $Variant"
        if ($LASTEXITCODE -ne 0) { throw 'Cannot commit the topology fixture' }
        $null = New-Item -ItemType Directory -Path (Join-Path $Root '.git/info') -Force
        $null = New-Item -ItemType Directory -Path (Join-Path $Root '.semctx')
        Copy-Item -LiteralPath (Join-Path $Workspace 'config.json') -Destination (Join-Path $Root '.semctx/config.json')
        & $Python (Join-Path $Probe 'overlay.py') --materialize $Root
        if ($LASTEXITCODE -ne 0) { throw 'Cannot materialize the pinned topology dependencies' }
        $Roots[$Variant] = & $Python -c 'from pathlib import Path; import sys; print(Path(sys.argv[1]).resolve(strict=True))' $Root
        if ($LASTEXITCODE -ne 0 -or !$Roots[$Variant]) { throw 'Cannot normalize the topology fixture root' }
    }
    $env:SEMCTX_WINDOWS_TOPOLOGY_ROOT_A = $Roots['a']
    $env:SEMCTX_WINDOWS_TOPOLOGY_ROOT_B = $Roots['b']
    $env:SEMCTX_WINDOWS_TOPOLOGY_SDK = Join-Path $FrozenInputs 'sdk.json'
    $env:SEMCTX_WINDOWS_TOPOLOGY_LEDGER = Join-Path $Probe 'inventory.json'
    $Test = 'capture::windows_v8_topology_collects_two_distinct_clean_heads'
    $Result = & cargo test --locked --offline --release -j 2 --manifest-path (Join-Path $Producer 'Cargo.toml') --target x86_64-pc-windows-msvc --target-dir $LauncherTarget --features windows-v8-publication-preview --lib $Test -- --ignored --exact --show-output --color never
    $ExitCode = $LASTEXITCODE
    $Result | Set-Content -LiteralPath (Join-Path $Evidence 'physical-topology-collection.txt') -Encoding UTF8
    $Result | Write-Output
    if ($ExitCode -ne 0 -or $Result -cnotcontains 'running 1 test' -or
        $Result -cnotcontains "test $Test ... ok") {
        throw 'Windows physical topology collection did not pass exactly once'
    }
}
if ($ProductSourceHead) {
    $Capture = Join-Path $Attempt 'product-reference'
    $Observation = & $Python (Join-Path $Probe 'hosted-record-witness.py') $Checkout $FrozenInputs $Assets $Candidate $Evidence $Git $Bun $Capture $LauncherTarget --capture-product-reference
    if ($LASTEXITCODE -ne 0) { throw 'Windows V8 product stock reference capture failed' }
    $Measured = $Observation | ConvertFrom-Json
    if ($Measured.sourceHead -cne $ProductSourceHead) { throw 'Windows V8 stock reference came from another source head' }
    $Prepared = Join-Path $Attempt 'product-input'
    $Prepare = Join-Path $Checkout 'scripts/native-windows-v8-product.ts'
    $Reference = Join-Path $Capture 'evidence'
    $ProductFrozen = $FrozenInputs
    $PhysicalInput = @()
    if ($env:SEMCTX_WINDOWS_PHYSICAL_FLAT_TEST_COVERAGE_WITNESS -eq '1') {
        $ProductFrozen = $CoverageFrozen
        $PhysicalInput = @('--physical-flat-test', $Fixture, (Join-Path $Probe 'inventory.json'))
    }
    $ReceiptDigest = & $Bun $Prepare --prepare $Checkout $Candidate $Assets $ProductFrozen $Reference $Prepared $ProductSourceHead ([string]$Measured.workerBytes) $Measured.workerSha256 $Measured.hostAssetManifestSha256 $Measured.referenceSha256 @PhysicalInput
    if ($LASTEXITCODE -ne 0 -or $ReceiptDigest -cnotmatch '^[a-f0-9]{64}$') { throw 'Windows V8 product input was not prepared' }
    Set-Content -LiteralPath (Join-Path $Attempt 'product-input.sha256') -Value $ReceiptDigest -Encoding ascii
    return
}
$RecordWork = Join-Path $Attempt 'first-record'
& $Python (Join-Path $Probe 'hosted-record-witness.py') $Checkout $FrozenInputs $Assets $Candidate $Evidence $Git $Bun $RecordWork $LauncherTarget
if ($LASTEXITCODE -ne 0) { throw 'Windows retained V8 first record parity failed' }
if ($env:SEMCTX_WINDOWS_PHYSICAL_FLAT_TEST_RECORD_WITNESS -eq '1') {
    $Inventory = Join-Path $Probe 'inventory.json'
    $PhysicalRecordWork = Join-Path $Attempt 'physical-flat-first-record'
    & $Python (Join-Path $Probe 'hosted-record-witness.py') $Checkout $CoverageFrozen $Assets $Candidate $Evidence $Git $Bun $PhysicalRecordWork $LauncherTarget --physical-flat-test-record $Fixture $Inventory
    if ($LASTEXITCODE -ne 0) { throw 'Windows retained V8 physical flat first record parity failed' }
}
