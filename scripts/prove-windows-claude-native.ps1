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
if (-not $IsWindows -or [Runtime.InteropServices.RuntimeInformation]::OSArchitecture -ne 'X64') { throw 'Expected Windows x64' }
if ($Mode -eq 'offline-guest' -and @(Get-NetIPInterface | Where-Object { $_.ConnectionState -eq 'Connected' -and $_.InterfaceIndex -ne 1 }).Count) {
    throw 'Expected an isolated Windows guest without a connected network adapter'
}
if ($ExpectedLockSha256 -cnotmatch '^[0-9a-f]{64}$' -or $SourceCommit -cnotmatch '^[0-9a-f]{40}$') {
    throw 'Expected exact lock hash and source commit'
}
$Inputs = [System.IO.Path]::GetFullPath($Inputs)
$Node = [System.IO.Path]::GetFullPath($Node)
$NpmCli = [System.IO.Path]::GetFullPath($NpmCli)
$Git = [System.IO.Path]::GetFullPath($Git)
$Python = [System.IO.Path]::GetFullPath($Python)
$systemRoot = (Resolve-Path -LiteralPath $env:SystemRoot).ProviderPath
$systemBin = Join-Path $systemRoot 'System32'
$lock = Join-Path $Inputs 'lock'
if (Test-Path -LiteralPath (Join-Path $lock '.npmrc')) { throw 'Unexpected project npm configuration' }
if ((Get-FileHash (Join-Path $lock 'package-lock.json') -Algorithm SHA256).Hash -ine $ExpectedLockSha256) {
    throw 'Selector lock does not match the assembled lock'
}
$scratch = Join-Path ([System.IO.Path]::GetTempPath()) "semctx-claude-$([Guid]::NewGuid().ToString('N'))"
New-Item -ItemType Directory -Path $scratch | Out-Null
try {
    $consumer = New-Item -ItemType Directory -Path (Join-Path $scratch 'consumer')
    $vendor = New-Item -ItemType Directory -Path (Join-Path $scratch 'vendor')
    $fixtureHome = (New-Item -ItemType Directory -Path (Join-Path $scratch 'home')).FullName
    $temporary = (New-Item -ItemType Directory -Path (Join-Path $scratch 'temp')).FullName
    $appData = (New-Item -ItemType Directory -Path (Join-Path $fixtureHome 'AppData/Roaming')).FullName
    $localAppData = (New-Item -ItemType Directory -Path (Join-Path $fixtureHome 'AppData/Local')).FullName
    $userConfig = (New-Item -ItemType File -Path (Join-Path $scratch 'user.npmrc')).FullName
    $globalConfig = (New-Item -ItemType File -Path (Join-Path $scratch 'global.npmrc')).FullName
    $childEnvironment = @{
        SystemRoot = $systemRoot
        SystemDrive = [System.IO.Path]::GetPathRoot($systemRoot).TrimEnd([char]92)
        WINDIR = $systemRoot
        ComSpec = Join-Path $systemBin 'cmd.exe'
        PATHEXT = '.EXE'
        NoDefaultCurrentDirectoryInExePath = '1'
        PATH = $systemBin
        HOME = $fixtureHome
        USERPROFILE = $fixtureHome
        APPDATA = $appData
        LOCALAPPDATA = $localAppData
        TEMP = $temporary
        TMP = $temporary
        npm_config_cache = Join-Path $scratch 'npm-cache'
        npm_config_userconfig = $userConfig
        npm_config_globalconfig = $globalConfig
    }
    function Invoke-IsolatedTool(
        [string]$Program,
        [string[]]$Arguments,
        [string]$Directory,
        [string]$Failure,
        [switch]$Capture,
        [ValidateRange(1, 600000)][int]$TimeoutMilliseconds = 120000
    ) {
        $start = [System.Diagnostics.ProcessStartInfo]::new()
        $start.FileName = $Program
        $start.WorkingDirectory = $Directory
        $start.UseShellExecute = $false
        $start.RedirectStandardOutput = $Capture.IsPresent
        $start.Environment.Clear()
        foreach ($entry in $childEnvironment.GetEnumerator()) { $start.Environment[$entry.Key] = $entry.Value }
        foreach ($argument in $Arguments) { $start.ArgumentList.Add($argument) }
        $elapsed = [System.Diagnostics.Stopwatch]::StartNew()
        $child = [System.Diagnostics.Process]::Start($start)
        try {
            if ($Capture) { $stdout = $child.StandardOutput.ReadToEndAsync() }
            $remaining = [Math]::Max(0, $TimeoutMilliseconds - [int]$elapsed.ElapsedMilliseconds)
            if (-not $child.WaitForExit($remaining)) {
                try { $child.Kill($true) }
                catch {
                    if (-not $child.HasExited) { throw "${Failure}: timed out and could not terminate process tree" }
                }
                if (-not $child.WaitForExit(5000)) { throw "${Failure}: timed out and process did not exit after termination" }
                throw "${Failure}: timed out"
            }
            if ($child.ExitCode -ne 0) { throw $Failure }
            if ($Capture) {
                $remaining = [Math]::Max(0, $TimeoutMilliseconds - [int]$elapsed.ElapsedMilliseconds)
                if (-not $stdout.Wait($remaining)) { throw "${Failure}: timed out collecting stdout after process exit" }
                return $stdout.Result.TrimEnd("`r", "`n")
            }
        }
        finally { $child.Dispose() }
    }
    Copy-Item (Join-Path $lock '*') $consumer.FullName
    function Expand-PinnedArtifact([string]$Archive, [string]$Integrity, [string]$Member) {
        $sha = [System.Security.Cryptography.SHA512]::Create()
        try {
            $stream = [System.IO.File]::OpenRead($Archive)
            try { $actual = [Convert]::ToBase64String($sha.ComputeHash($stream)) }
            finally { $stream.Dispose() }
        }
        finally { $sha.Dispose() }
        if ($actual -cne $Integrity) { throw "Host artifact SHA512 mismatch: $Archive" }
        Invoke-IsolatedTool (Join-Path $systemBin 'tar.exe') @('-xzf', $Archive, '-C', $vendor.FullName, $Member) $scratch "Host artifact extraction failed: $Archive"
    }
    Expand-PinnedArtifact (Join-Path $Inputs 'claude-code-win32-x64-2.1.229.tgz') 'vZXu2GKE+ei47JmR37yIE66JmZfyoIhBvkoAAwjWj/dUTztV+GnLZORG9kKCHxwTIN2Wa9A77LowJ0/CIJ06Sg==' 'package/claude.exe'
    Expand-PinnedArtifact (Join-Path $Inputs 'bun-windows-x64-1.4.3.tgz') '9pV16qXHTFvZDH61S8hpdpVBbWmvEqekczLF54zTnQHKP28D6yRCNLrD/7jVbXYR61fQYAx4FSBgzCxGCKb3rQ==' 'package/bin/bun.exe'
    $nodeVersion = Invoke-IsolatedTool $Node @('--version') $consumer.FullName 'Cannot read Node version' -Capture
    $npmVersion = Invoke-IsolatedTool $Node @($NpmCli, '--version') $consumer.FullName 'Cannot read npm version' -Capture
    if ($nodeVersion -cne 'v22.12.0' -or $npmVersion -cne '10.9.0') { throw 'Node/npm version mismatch' }
    foreach ($setting in 'userconfig', 'globalconfig', 'cache') {
        $expected = $childEnvironment["npm_config_$setting"]
        $actual = Invoke-IsolatedTool $Node @($NpmCli, 'config', 'get', $setting) $consumer.FullName "Cannot read npm $setting" -Capture
        if ($actual -cne $expected) { throw "npm $setting did not resolve to the isolated path" }
    }
    Invoke-IsolatedTool $Node @($NpmCli, 'ci', '--offline', '--ignore-scripts', '--no-audit', '--no-fund') $consumer.FullName 'Exact lock install failed'
    $installed = Join-Path $consumer.FullName 'node_modules/semctx-native-preview-win32-x64'
    $proof = Join-Path $temporary 'proof'
    $expectedPackage = New-Item -ItemType Directory -Path (Join-Path $scratch 'expected-package')
    $lockManifest = Get-Content -Raw -LiteralPath (Join-Path $consumer.FullName 'package-lock.json') | ConvertFrom-Json -AsHashtable
    if ($lockManifest -isnot [System.Collections.IDictionary] -or $lockManifest['packages'] -isnot [System.Collections.IDictionary]) {
        throw 'Expected a package inventory in the lock'
    }
    $platform = $lockManifest['packages']['node_modules/semctx-native-preview-win32-x64']
    if ($platform -isnot [System.Collections.IDictionary] -or $platform['resolved'] -isnot [string] -or
        $platform['resolved'] -cnotmatch '^file:(semctx-native-preview-win32-x64-[0-9A-Za-z.+-]+\.tgz)$') {
        throw 'Expected a local Windows platform archive in the lock'
    }
    $archive = Join-Path $consumer.FullName $Matches[1]
    Invoke-IsolatedTool (Join-Path $systemBin 'tar.exe') @('-xzf', $archive, '-C', $expectedPackage.FullName, 'package/semctx-mcp.exe') $scratch 'Windows preview payload extraction failed'
    $expectedHash = (Get-FileHash -LiteralPath (Join-Path $expectedPackage.FullName 'package/semctx-mcp.exe') -Algorithm SHA256).Hash
    $installedHash = (Get-FileHash -LiteralPath (Join-Path $installed 'semctx-mcp.exe') -Algorithm SHA256).Hash
    if ($installedHash -cne $expectedHash) { throw 'Installed Windows MCP differs from the locked archive' }
    $witnessArguments = @(
        '-I', (Join-Path $Inputs 'witness.py'),
        '--claude', (Join-Path $vendor.FullName 'package/claude.exe'),
        '--reference-bun', (Join-Path $vendor.FullName 'package/bin/bun.exe'),
        '--node', $Node, '--windows-git', $Git, '--windows-mode', $Mode,
        '--installed-native-package', $installed,
        '--marketplace-archive', (Join-Path $Inputs 'marketplace.tar'),
        '--source-commit', $SourceCommit, '--out', $proof
    )
    Invoke-IsolatedTool $Python $witnessArguments $scratch 'Installed Claude Windows witness failed' -TimeoutMilliseconds 420000
    [System.IO.File]::Copy((Join-Path $proof 'receipt.json'), $outputFile, $false)
}
finally {
    $directory = [System.IO.DirectoryInfo]::new($scratch)
    for ($attempt = 0; $attempt -lt 5; $attempt++) {
        $directory.Refresh()
        try {
            $directory.Delete($true)
            break
        }
        catch {
            $cause = $_.Exception.InnerException
            if ($cause -is [System.IO.DirectoryNotFoundException]) { break }
            if ($attempt -eq 4 -or ($cause -isnot [System.IO.IOException] -and $cause -isnot [System.UnauthorizedAccessException])) { throw }
            Start-Sleep -Milliseconds 250
        }
    }
}
