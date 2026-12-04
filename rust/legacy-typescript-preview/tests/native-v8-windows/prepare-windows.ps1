param(
    [Parameter(Mandatory=$true)][string]$Work,
    [Parameter(Mandatory=$true)][string]$ProducerPins
)
$ErrorActionPreference = 'Stop'
if ($env:RUNNER_OS -ne 'Windows' -or $env:RUNNER_ARCH -ne 'X64') { throw 'Expected native Windows x64 hosted runner' }
$Pin = Get-Content -Raw (Join-Path $PSScriptRoot 'release-pin.json') | ConvertFrom-Json
$Toolchain = (& rustc -Vv) -join "`n"
if ($LASTEXITCODE -ne 0 -or $Toolchain -notmatch '(?m)^host: x86_64-pc-windows-msvc$' -or $Toolchain -notmatch '(?m)^release: 1.95.0$') { throw 'Unexpected Rust toolchain' }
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
Push-Location -LiteralPath $FullDriver
try {
    & cargo +1.95.0 rustc --offline --locked --release -- -l dylib=advapi32
    if ($LASTEXITCODE -ne 0) { throw 'Native V8 link failed' }
} finally {
    Pop-Location
}
$BuildReceipts = @(Get-ChildItem -Path (Join-Path $env:CARGO_TARGET_DIR 'release/build/v8-*/output') -File)
if ($BuildReceipts.Count -ne 1) { throw 'V8 linker inputs unavailable' }
$LinkFlags = Get-Content -Raw -LiteralPath $BuildReceipts[0].FullName
if ($LinkFlags -notmatch '(?m)^cargo:rustc-link-lib=libcpmt\r?$' -or
    $LinkFlags -match '(?m)^cargo:rustc-link-lib=(?:dylib=)?msvcprt\r?$') { throw 'V8 C++ CRT mismatch' }
