# Direct verified installer for Semctx on Windows (x64).
# Works on Windows PowerShell 5.1+ and PowerShell 7+ (pwsh).
# Downloads release binaries directly from GitHub Releases (no npm required),
# verifies archive SHA-256 fail-closed, validates full bundle inventory,
# writes .semctx-bundle-manifest.json, and installs atomically without
# traversing symbolic links or NTFS junctions.
param(
  [string]$Version = $env:SEMCTX_VERSION,
  [string]$InstallDir = $env:SEMCTX_INSTALL_DIR,
  [string]$ReleaseBaseUrl = $env:SEMCTX_RELEASE_BASE_URL,
  [string]$Repository = $(if ($env:SEMCTX_REPO) { $env:SEMCTX_REPO } else { "hoklims/semctx" }),
  [string]$ApiBaseUrl = $(if ($env:SEMCTX_API_BASE_URL) { $env:SEMCTX_API_BASE_URL } else { "https://api.github.com" })
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"

try {
  [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
} catch {
  # Ignore on runtimes where ServicePointManager TLS configuration is managed automatically.
}

function Fail([string]$Message) {
  throw "semctx installer error: $Message"
}

function Test-EntryExistsNoFollow([string]$Path) {
  if ([string]::IsNullOrWhiteSpace($Path)) { return $false }
  try {
    [void][System.IO.File]::GetAttributes($Path)
    return $true
  } catch {
    return $false
  }
}

# PowerShell 5.1 Remove-Item -Recurse can traverse NTFS junctions.
# Walk entries explicitly and delete reparse points without descending into targets.
function Remove-DirectorySafely([string]$Path) {
  if ([string]::IsNullOrWhiteSpace($Path)) { return }
  $attrs = $null
  try {
    $attrs = [System.IO.File]::GetAttributes($Path)
  } catch {
    return
  }
  $isReparse = (($attrs -band [System.IO.FileAttributes]::ReparsePoint) -ne 0)
  $isDir = (($attrs -band [System.IO.FileAttributes]::Directory) -ne 0)
  if ($isReparse) {
    if ($isDir) {
      [System.IO.Directory]::Delete($Path, $false)
    } else {
      [System.IO.File]::Delete($Path)
    }
    return
  }
  if (-not $isDir) {
    if (($attrs -band [System.IO.FileAttributes]::ReadOnly) -ne 0) {
      [System.IO.File]::SetAttributes($Path, ($attrs -band (-bnot [System.IO.FileAttributes]::ReadOnly)))
    }
    [System.IO.File]::Delete($Path)
    return
  }
  foreach ($child in [System.IO.Directory]::GetFileSystemEntries($Path)) {
    Remove-DirectorySafely -Path $child
  }
  [System.IO.Directory]::Delete($Path, $false)
}

function Assert-WindowsX64 {
  if (-not [Environment]::Is64BitOperatingSystem) {
    Fail "unsupported operating system architecture (Windows x64 required)"
  }
  $arch = $env:PROCESSOR_ARCHITECTURE
  $wowArch = $env:PROCESSOR_ARCHITEW6432
  if ($arch -ne "AMD64" -and $wowArch -ne "AMD64") {
    Fail "unsupported processor architecture '$arch' (Windows x64 / AMD64 required)"
  }
}

function Assert-ValidVersionTag([string]$Tag) {
  if ([string]::IsNullOrWhiteSpace($Tag)) {
    Fail "SEMCTX_VERSION cannot be empty"
  }
  if ($Tag -in @("main", "master", "latest", "stable")) {
    Fail "SEMCTX_VERSION must be a tagged release (vX.Y.Z), never '$Tag'"
  }
  if ($Tag -cnotmatch '^v(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)(?:-[0-9A-Za-z.-]+)?$') {
    Fail "invalid SEMCTX_VERSION '$Tag' (expected vX.Y.Z)"
  }
}

function Resolve-VersionTag([string]$Requested, [string]$ApiRoot, [string]$Repo) {
  if (-not [string]::IsNullOrWhiteSpace($Requested)) {
    Assert-ValidVersionTag $Requested
    return $Requested
  }
  $latestUrl = "$($ApiRoot.TrimEnd('/'))/repos/$Repo/releases/latest"
  $response = Invoke-RestMethod -Uri $latestUrl -Headers @{ "User-Agent" = "semctx-installer" } -UseBasicParsing
  if ($null -eq $response -or [string]::IsNullOrWhiteSpace([string]$response.tag_name)) {
    Fail "failed to resolve latest release tag from $latestUrl"
  }
  $tag = [string]$response.tag_name
  Assert-ValidVersionTag $tag
  return $tag
}

function Get-ExpectedArchiveSha256([string]$ChecksumsPath, [string]$AssetName) {
  $lines = Get-Content -Path $ChecksumsPath -Encoding UTF8
  $foundDigests = New-Object System.Collections.Generic.List[string]
  foreach ($rawLine in $lines) {
    $line = $rawLine.Trim()
    if ([string]::IsNullOrEmpty($line)) { continue }
    if ($line -match '^([0-9a-fA-F]{64})\s+\*?(.+)$') {
      $digest = $Matches[1].ToLowerInvariant()
      $name = $Matches[2].Trim()
      if ($name -ceq $AssetName) {
        $foundDigests.Add($digest)
      }
    } else {
      Fail "malformed line in checksums.sha256: $line"
    }
  }
  if ($foundDigests.Count -ne 1) {
    Fail "expected exactly one SHA-256 entry for $AssetName in checksums.sha256 (found $($foundDigests.Count))"
  }
  return $foundDigests[0]
}

function Expand-ZipSafely([string]$ArchivePath, [string]$StageDir) {
  Add-Type -AssemblyName System.IO.Compression.FileSystem
  $stageFull = [System.IO.Path]::GetFullPath($StageDir)
  if (-not $stageFull.EndsWith([System.IO.Path]::DirectorySeparatorChar)) {
    $stageFull = "$stageFull$([System.IO.Path]::DirectorySeparatorChar)"
  }
  $zip = [System.IO.Compression.ZipFile]::OpenRead($ArchivePath)
  try {
    foreach ($entry in $zip.Entries) {
      $normalized = $entry.FullName.Replace('\', '/')
      if ($normalized.StartsWith('/') -or $normalized.Contains('..') -or $normalized.Contains(':')) {
        Fail "archive contains unsafe path: $($entry.FullName)"
      }
      $destPath = [System.IO.Path]::GetFullPath((Join-Path $StageDir $entry.FullName))
      if (-not $destPath.StartsWith($stageFull, [System.StringComparison]::OrdinalIgnoreCase)) {
        Fail "archive entry escapes staging directory: $($entry.FullName)"
      }
      if ($entry.FullName.EndsWith('/') -or $entry.FullName.EndsWith('\')) {
        [void][System.IO.Directory]::CreateDirectory($destPath)
      } else {
        $parent = [System.IO.Path]::GetDirectoryName($destPath)
        if (-not [string]::IsNullOrEmpty($parent)) {
          [void][System.IO.Directory]::CreateDirectory($parent)
        }
        [System.IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $destPath, $true)
      }
    }
  } finally {
    $zip.Dispose()
  }
}

function Assert-NoReparsePoints([string]$RootDir) {
  $rootAttrs = [System.IO.File]::GetAttributes($RootDir)
  if (($rootAttrs -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) {
    Fail "bundle root is a symbolic link or junction"
  }
  $stack = New-Object System.Collections.Generic.Stack[string]
  $stack.Push($RootDir)
  while ($stack.Count -gt 0) {
    $current = $stack.Pop()
    foreach ($child in [System.IO.Directory]::GetFileSystemEntries($current)) {
      $attrs = [System.IO.File]::GetAttributes($child)
      if (($attrs -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) {
        Fail "bundle contains symbolic link or junction: $child"
      }
      if (($attrs -band [System.IO.FileAttributes]::Directory) -ne 0) {
        $stack.Push($child)
      }
    }
  }
}

function Test-RealFile([string]$Path) {
  if (-not (Test-EntryExistsNoFollow $Path)) { return $false }
  $attrs = [System.IO.File]::GetAttributes($Path)
  return ((($attrs -band [System.IO.FileAttributes]::ReparsePoint) -eq 0) -and (($attrs -band [System.IO.FileAttributes]::Directory) -eq 0))
}

function Test-RealDirectory([string]$Path) {
  if (-not (Test-EntryExistsNoFollow $Path)) { return $false }
  $attrs = [System.IO.File]::GetAttributes($Path)
  return ((($attrs -band [System.IO.FileAttributes]::ReparsePoint) -eq 0) -and (($attrs -band [System.IO.FileAttributes]::Directory) -ne 0))
}

function Verify-AndWriteBundleManifest(
  [string]$StageDir,
  [string]$PlainVersion,
  [string]$Target,
  [string]$AssetName,
  [string]$ArchiveSha256
) {
  Assert-NoReparsePoints $StageDir

  $binDir = Join-Path $StageDir "bin"
  $rustParserDir = Join-Path $binDir "rust-parser"
  $tsLibDir = Join-Path $binDir "typescript-lib"

  if (-not (Test-RealDirectory $binDir)) { Fail "extracted archive is missing bin/ directory" }
  if (-not (Test-RealDirectory $rustParserDir)) { Fail "extracted archive is missing bin/rust-parser/ directory" }
  if (-not (Test-RealDirectory $tsLibDir)) { Fail "extracted archive is missing bin/typescript-lib/ directory" }

  $requiredRelPaths = New-Object System.Collections.Generic.List[string]
  foreach ($rel in @(
    "bin/semctx.exe",
    "bin/semctx-typescript-indexer.exe",
    "bin/rust-parser/web-tree-sitter.wasm",
    "bin/rust-parser/tree-sitter-rust.wasm"
  )) {
    $full = Join-Path $StageDir ($rel.Replace('/', '\'))
    if (-not (Test-RealFile $full)) {
      Fail "extracted archive is missing required file $rel"
    }
    $requiredRelPaths.Add($rel)
  }

  $tsEntries = @(Get-ChildItem -LiteralPath $tsLibDir -Force | Sort-Object Name)
  if ($tsEntries.Count -eq 0) {
    Fail "extracted archive bin/typescript-lib/ directory is empty"
  }
  foreach ($entry in $tsEntries) {
    if ($entry.PSIsContainer -or (($entry.Attributes -band [System.IO.FileAttributes]::ReparsePoint) -ne 0)) {
      Fail "bin/typescript-lib/$($entry.Name) is not a regular file"
    }
    if (-not $entry.Name.EndsWith(".d.ts", [System.StringComparison]::Ordinal)) {
      Fail "bin/typescript-lib/ contains non-.d.ts entry: $($entry.Name)"
    }
    $requiredRelPaths.Add("bin/typescript-lib/$($entry.Name)")
  }

  $sortedPaths = @($requiredRelPaths | Sort-Object -Unique)
  $filesMap = [ordered]@{}
  foreach ($rel in $sortedPaths) {
    $full = Join-Path $StageDir ($rel.Replace('/', '\'))
    $digest = (Get-FileHash -LiteralPath $full -Algorithm SHA256).Hash.ToLowerInvariant()
    $filesMap[$rel] = $digest
  }

  $manifest = [ordered]@{
    schemaVersion = 1
    version       = $PlainVersion
    target        = $Target
    archiveAsset  = $AssetName
    archiveSha256 = $ArchiveSha256
    files         = $filesMap
  }

  $json = ($manifest | ConvertTo-Json -Depth 4).Replace("`r`n", "`n") + "`n"
  $manifestPath = Join-Path $StageDir ".semctx-bundle-manifest.json"
  $utf8NoBom = New-Object System.Text.UTF8Encoding($false)
  [System.IO.File]::WriteAllText($manifestPath, $json, $utf8NoBom)
}

Assert-WindowsX64

if ([string]::IsNullOrWhiteSpace($InstallDir)) {
  if ([string]::IsNullOrWhiteSpace($env:LOCALAPPDATA)) {
    Fail "LOCALAPPDATA is not set and SEMCTX_INSTALL_DIR was not provided"
  }
  $InstallDir = Join-Path $env:LOCALAPPDATA "semctx"
}
$trimmedInstallDir = $InstallDir.Trim().TrimEnd('\', '/')
if ([string]::IsNullOrWhiteSpace($trimmedInstallDir) -or $trimmedInstallDir -match '^[A-Za-z]:$') {
  Fail "invalid SEMCTX_INSTALL_DIR: $InstallDir"
}
$InstallDir = [System.IO.Path]::GetFullPath($trimmedInstallDir).TrimEnd('\', '/')
$installParent = Split-Path -Parent $InstallDir
if ([string]::IsNullOrEmpty($installParent)) {
  Fail "invalid SEMCTX_INSTALL_DIR: $InstallDir"
}
[void][System.IO.Directory]::CreateDirectory($installParent)

$target = "win32-x64"
$nonce = [Guid]::NewGuid().ToString("N").Substring(0, 12)
$workDir = Join-Path $installParent ".semctx-install-$PID-$nonce"
[void][System.IO.Directory]::CreateDirectory($workDir)

try {
  $versionTag = Resolve-VersionTag -Requested $Version -ApiRoot $ApiBaseUrl -Repo $Repository
  $plainVersion = $versionTag.Substring(1)
  $asset = "semctx-$versionTag-$target.zip"

  $baseUrl = if (-not [string]::IsNullOrWhiteSpace($ReleaseBaseUrl)) {
    $ReleaseBaseUrl.TrimEnd('/')
  } else {
    "https://github.com/$Repository/releases/download/$versionTag"
  }

  $checksumsFile = Join-Path $workDir "checksums.sha256"
  $archiveFile = Join-Path $workDir $asset

  Invoke-WebRequest -Uri "$baseUrl/checksums.sha256" -OutFile $checksumsFile -Headers @{ "User-Agent" = "semctx-installer" } -UseBasicParsing
  $expectedSha = Get-ExpectedArchiveSha256 -ChecksumsPath $checksumsFile -AssetName $asset

  Invoke-WebRequest -Uri "$baseUrl/$asset" -OutFile $archiveFile -Headers @{ "User-Agent" = "semctx-installer" } -UseBasicParsing
  $actualSha = (Get-FileHash -LiteralPath $archiveFile -Algorithm SHA256).Hash.ToLowerInvariant()
  if ($actualSha -cne $expectedSha) {
    Fail "SHA-256 mismatch for ${asset}: expected $expectedSha, got $actualSha"
  }

  $stageDir = Join-Path $workDir "stage"
  [void][System.IO.Directory]::CreateDirectory($stageDir)
  Expand-ZipSafely -ArchivePath $archiveFile -StageDir $stageDir
  Verify-AndWriteBundleManifest -StageDir $stageDir -PlainVersion $plainVersion -Target $target -AssetName $asset -ArchiveSha256 $actualSha

  $backupDir = $null
  if (Test-EntryExistsNoFollow $InstallDir) {
    $existingAttrs = [System.IO.File]::GetAttributes($InstallDir)
    if (($existingAttrs -band [System.IO.FileAttributes]::ReparsePoint) -ne 0) {
      Remove-DirectorySafely -Path $InstallDir
    } else {
      $backupDir = Join-Path $installParent ".semctx-backup-$PID-$nonce"
      Move-Item -LiteralPath $InstallDir -Destination $backupDir
    }
  }

  try {
    Move-Item -LiteralPath $stageDir -Destination $InstallDir
  } catch {
    if ($null -ne $backupDir -and (Test-EntryExistsNoFollow $backupDir)) {
      Move-Item -LiteralPath $backupDir -Destination $InstallDir
    }
    throw
  }

  if ($null -ne $backupDir -and (Test-EntryExistsNoFollow $backupDir)) {
    Remove-DirectorySafely -Path $backupDir
  }

  Write-Output "Installed semctx $versionTag ($target) into $InstallDir"
  Write-Output "Add $(Join-Path $InstallDir 'bin') to PATH to invoke semctx directly."
} finally {
  Remove-DirectorySafely -Path $workDir
}
