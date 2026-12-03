param(
    [Parameter(Mandatory = $true)][string]$Inputs,
    [Parameter(Mandatory = $true)][string]$Output,
    [Parameter(Mandatory = $true)][string]$Node,
    [Parameter(Mandatory = $true)][string]$NpmCli,
    [Parameter(Mandatory = $true)][string]$Git,
    [Parameter(Mandatory = $true)][string]$Python,
    [Parameter(Mandatory = $true)][string]$ExpectedLockSha256,
    [Parameter(Mandatory = $true)][string]$SourceCommit,
    [Parameter(Mandatory = $true)][ValidateSet('github-runner', 'offline-guest')][string]$Mode
)
$ErrorActionPreference = 'Stop'
$outputFile = [System.IO.Path]::GetFullPath($Output)
if (Test-Path -LiteralPath $outputFile) { throw 'Expected a new receipt file' }
if ([Runtime.InteropServices.RuntimeInformation]::OSArchitecture -ne 'X64') { throw 'Expected Windows x64' }
if ($Mode -eq 'offline-guest' -and @(Get-NetIPInterface | Where-Object { $_.ConnectionState -eq 'Connected' -and $_.InterfaceIndex -ne 1 }).Count) {
    throw 'Expected an isolated Windows guest without a connected network adapter'
}
if ($ExpectedLockSha256 -cnotmatch '^[0-9a-f]{64}$' -or $SourceCommit -cnotmatch '^[0-9a-f]{40}$') {
    throw 'Expected exact lock hash and source commit'
}
$lock = Join-Path $Inputs 'lock'
if ((Get-FileHash (Join-Path $lock 'package-lock.json') -Algorithm SHA256).Hash -ine $ExpectedLockSha256) {
    throw 'Selector lock does not match the assembled lock'
}
$scratch = Join-Path ([System.IO.Path]::GetTempPath()) "semctx-codex-$([Guid]::NewGuid().ToString('N'))"
$savedEnvironment = @{}
foreach ($name in 'HOME', 'USERPROFILE', 'APPDATA', 'LOCALAPPDATA', 'npm_config_cache', 'npm_config_userconfig') {
    $savedEnvironment[$name] = [Environment]::GetEnvironmentVariable($name, 'Process')
}
New-Item -ItemType Directory -Path $scratch | Out-Null
$proofSucceeded = $false
try {
    $consumer = New-Item -ItemType Directory -Path (Join-Path $scratch 'consumer')
    $vendor = New-Item -ItemType Directory -Path (Join-Path $scratch 'vendor')
    $fixtureHome = New-Item -ItemType Directory -Path (Join-Path $scratch 'home')
    $env:HOME = $fixtureHome.FullName
    $env:USERPROFILE = $fixtureHome.FullName
    $env:APPDATA = Join-Path $fixtureHome.FullName 'AppData'
    $env:LOCALAPPDATA = Join-Path $fixtureHome.FullName 'LocalAppData'
    $env:npm_config_cache = Join-Path $scratch 'npm-cache'
    $env:npm_config_userconfig = Join-Path $scratch 'npmrc'
    New-Item -ItemType File -Path $env:npm_config_userconfig | Out-Null
    Copy-Item (Join-Path $lock '*') $consumer.FullName
    $codexArchive = Join-Path $Inputs 'openai-codex-0.147.0-win32-x64.tgz'
    $sha = [System.Security.Cryptography.SHA512]::Create()
    try {
        $stream = [System.IO.File]::OpenRead($codexArchive)
        try { $codexIntegrity = [Convert]::ToBase64String($sha.ComputeHash($stream)) }
        finally { $stream.Dispose() }
    }
    finally { $sha.Dispose() }
    if ($codexIntegrity -cne 'oT7Ss5fAPf2fiWE9QNURqZcQGAAawSVxmIUdgPzckq4KFZAM+pRz9JbM4Rr498CjtbNgTOjWvDJ+DXvIBSfOPA==') {
        throw 'Codex host archive SHA512 mismatch'
    }
    & (Join-Path $env:SystemRoot 'System32/tar.exe') -xzf $codexArchive -C $vendor.FullName
    if ($LASTEXITCODE) { throw 'Codex archive extraction failed' }
    Push-Location $consumer.FullName
    try {
        if ((& $Node --version) -cne 'v22.12.0' -or (& $Node $NpmCli --version) -cne '10.9.0') { throw 'Node/npm version mismatch' }
        & $Node $NpmCli ci --offline --ignore-scripts --no-audit --no-fund
        if ($LASTEXITCODE) { throw 'Exact lock install failed' }
    }
    finally { Pop-Location }
    $installed = Join-Path $consumer.FullName 'node_modules/semctx-native-preview-win32-x64'
    $proof = Join-Path $scratch 'proof'
    & $Python -I (Join-Path $Inputs 'witness.py') --codex (Join-Path $vendor.FullName 'package/vendor/x86_64-pc-windows-msvc/bin/codex.exe') --node $Node --windows-git $Git --windows-mode $Mode --installed-native-package $installed --marketplace-archive (Join-Path $Inputs 'marketplace.tar') --source-commit $SourceCommit --out $proof
    if ($LASTEXITCODE) { throw 'Installed Codex Windows witness failed' }
    [System.IO.File]::Copy((Join-Path $proof 'receipt.json'), $outputFile, $false)
    $proofSucceeded = $true
}
finally {
    foreach ($name in $savedEnvironment.Keys) {
        [Environment]::SetEnvironmentVariable($name, $savedEnvironment[$name], 'Process')
    }
    try { Remove-Item -LiteralPath $scratch -Recurse -Force }
    catch {
        if ($proofSucceeded) { throw }
        Write-Warning "Codex witness scratch cleanup failed: $($_.Exception.Message)"
    }
}
