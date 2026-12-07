param(
    [Parameter(Mandatory=$true)][string]$Work,
    [Parameter(Mandatory=$true)][string]$ProducerPins,
    [switch]$CaptureLinkReceipt
)
$ErrorActionPreference = 'Stop'
if ($env:RUNNER_OS -ne 'Windows' -or $env:RUNNER_ARCH -ne 'X64') { throw 'Expected native Windows x64 hosted runner' }
$Pin = Get-Content -Raw (Join-Path $PSScriptRoot 'release-pin.json') | ConvertFrom-Json
$Toolchain = (& rustc -Vv) -join "`n"
if ($LASTEXITCODE -ne 0 -or $Toolchain -notmatch '(?m)^host: x86_64-pc-windows-msvc$' -or $Toolchain -notmatch '(?m)^release: 1.95.0$') { throw 'Unexpected Rust toolchain' }
function Get-LinkReceiptSource {
    $Status = @(& git --no-optional-locks -C $PSScriptRoot status --porcelain=v1 --untracked-files=normal --ignore-submodules=none)
    if ($LASTEXITCODE -ne 0 -or $Status.Count -ne 0) { throw 'Windows V8 linker receipt requires a clean source checkout' }
    $Head = & git -C $PSScriptRoot rev-parse --verify HEAD
    if ($LASTEXITCODE -ne 0) { throw 'Windows V8 linker receipt source HEAD unavailable' }
    $Tree = & git -C $PSScriptRoot rev-parse --verify "${Head}^{tree}"
    if ($LASTEXITCODE -ne 0) { throw 'Windows V8 linker receipt source tree unavailable' }
    return @{ Head = $Head; Tree = $Tree }
}
if ($CaptureLinkReceipt) {
    $Work = [System.IO.Path]::GetFullPath($Work)
    $Source = Get-LinkReceiptSource
}
if (Test-Path -LiteralPath $Work) { throw 'Expected a new work directory' }
$null = New-Item -ItemType Directory -Path $Work
$env:CARGO_HOME = Join-Path $Work 'cargo'
$env:CARGO_TARGET_DIR = Join-Path $Work 'target'
$env:RUSTY_V8_ARCHIVE = Join-Path $Work $Pin.asset.name
$FullDriver = Join-Path $Work 'driver'
Copy-Item -Recurse (Join-Path $PSScriptRoot 'driver') $FullDriver
$Manifest = Join-Path $FullDriver 'Cargo.toml'
Copy-Item -LiteralPath $ProducerPins -Destination (Join-Path $FullDriver 'producer-inputs')
Move-Item -LiteralPath (Join-Path $FullDriver 'Cargo.toml.fixture') -Destination $Manifest
& curl.exe --fail --silent --show-error --location --proto '=https' --proto-redir '=https' --max-filesize 45211063 --output $env:RUSTY_V8_ARCHIVE $Pin.asset.browser_download_url
if ($LASTEXITCODE -ne 0) { throw 'Pinned rusty_v8 artifact unavailable' }
if ((Get-Item -LiteralPath $env:RUSTY_V8_ARCHIVE).Length -ne $Pin.observedBytes -or (Get-FileHash -LiteralPath $env:RUSTY_V8_ARCHIVE -Algorithm SHA256).Hash.ToLowerInvariant() -ne $Pin.observedSha256) { throw 'Prebuilt pin mismatch' }
& cargo fetch --locked --target x86_64-pc-windows-msvc --manifest-path $Manifest
if ($LASTEXITCODE -ne 0) { throw 'Locked crates unavailable' }
$Crate = @(Get-ChildItem -Path (Join-Path $env:CARGO_HOME 'registry/cache') -Recurse -Filter 'v8-0.91.1.crate')
if ($Crate.Count -ne 1 -or (Get-FileHash -LiteralPath $Crate[0].FullName -Algorithm SHA256).Hash.ToLowerInvariant() -ne '69026e2e8af55a4d2f20c0c17f690e8b31472bf76ab75b1205d3a0fab60c8f84') { throw 'Wrong v8 crate' }
$ICU = Join-Path $FullDriver 'icu73.dat'
& python (Join-Path $PSScriptRoot 'extract-icu.py') $Crate[0].FullName $ICU
if ($LASTEXITCODE -ne 0) { throw 'ICU data pin mismatch' }
$env:CARGO_NET_OFFLINE = 'true'
$env:CARGO_ENCODED_RUSTFLAGS = '-Ctarget-feature=+crt-static'
$LinkDiagnosticArguments = @()
if ($CaptureLinkReceipt) {
    $LinkMap = Join-Path $Work 'worker-link.map'
    $LinkInputs = Join-Path $Work 'worker-link-inputs.rsp'
    if ($LinkInputs.Length -ge 260) { throw 'Windows V8 linker receipt path is too long' }
    $LinkDiagnosticArguments = @('-C', "link-arg=/MAP:$LinkMap", '-C', "link-arg=/LINKREPROFULLPATHRSP:$LinkInputs")
}
try {
    Push-Location -LiteralPath $FullDriver
    try {
        & cargo +1.95.0 rustc --offline --locked --release -- -l dylib=advapi32 @LinkDiagnosticArguments
        if ($LASTEXITCODE -ne 0) { throw 'Native V8 link failed' }
    } finally {
        Pop-Location
    }
    $BuildReceipts = @(Get-ChildItem -Path (Join-Path $env:CARGO_TARGET_DIR 'release/build/v8-*/output') -File)
    if ($BuildReceipts.Count -ne 1) { throw 'V8 linker inputs unavailable' }
    $LinkFlags = Get-Content -Raw -LiteralPath $BuildReceipts[0].FullName
    if ($LinkFlags -notmatch '(?m)^cargo:rustc-link-lib=libcpmt\r?$' -or
        $LinkFlags -match '(?m)^cargo:rustc-link-lib=(?:dylib=)?msvcprt\r?$') { throw 'V8 C++ CRT mismatch' }
    if ($CaptureLinkReceipt) {
        $CurrentSource = Get-LinkReceiptSource
        if ($Source.Head -cne $CurrentSource.Head -or $Source.Tree -cne $CurrentSource.Tree) {
            throw 'Windows V8 linker receipt source changed'
        }
        $RustCommit = [regex]::Match($Toolchain, '(?m)^commit-hash: ([0-9a-f]{40})$').Groups[1].Value
        if (!$RustCommit) { throw 'Windows V8 linker receipt Rust source revision unavailable' }
        & python -I (Join-Path $PSScriptRoot 'observe-link.py') $LinkMap $LinkInputs `
            (Join-Path $env:CARGO_TARGET_DIR 'release/semctx-v8-diagnostic.exe') `
            (Join-Path $Work 'link-receipt.json') $Source.Head $Source.Tree $RustCommit `
            (Join-Path $FullDriver 'Cargo.lock') $env:RUSTY_V8_ARCHIVE $Crate[0].FullName $ICU
        if ($LASTEXITCODE -ne 0) { throw 'Windows V8 linker receipt unavailable' }
    }
} finally {
    if ($CaptureLinkReceipt) {
        foreach ($Trace in @($LinkMap, $LinkInputs)) {
            if (Test-Path -LiteralPath $Trace) { Remove-Item -LiteralPath $Trace }
        }
    }
}
