param(
  [Parameter(Mandatory)][string]$ExpectedHead,
  [Parameter(Mandatory)][string]$ExpectedLockSha256,
  [Parameter(Mandatory)][string]$LockDirectory,
  [Parameter(Mandatory)][string]$ProbeDirectory,
  [Parameter(Mandatory)][string]$Output
)
$ErrorActionPreference = 'Stop'
if ($env:RUNNER_OS -cne 'Windows' -or $env:RUNNER_ARCH -cne 'X64') { throw 'Windows x64 runner required' }
if ($ExpectedHead -cnotmatch '^[a-f0-9]{40}$' -or $ExpectedLockSha256 -cnotmatch '^[a-f0-9]{64}$') {
  throw 'Expected same-attempt head and lock digest'
}
$head = (git rev-parse --verify HEAD).Trim()
if ($LASTEXITCODE -ne 0 -or $head -cne $ExpectedHead) { throw 'Checkout head mismatch' }
$lock = Join-Path $LockDirectory 'package-lock.json'
if ((Get-FileHash -LiteralPath $lock -Algorithm SHA256).Hash.ToLowerInvariant() -cne $ExpectedLockSha256) {
  throw 'Selector lock digest mismatch'
}
$locator = Get-Content -Raw -LiteralPath (Join-Path $ProbeDirectory 'installed-entry-receipt.json') | ConvertFrom-Json
$omp = Join-Path $ProbeDirectory 'omp-windows-x64.exe'
$ompDigest = (Get-FileHash -LiteralPath $omp -Algorithm SHA256).Hash.ToLowerInvariant()
if ($locator.host -cne 'omp/18.1.11' -or $locator.assetSha256 -cne $ompDigest -or
    $locator.fileUrlSameIdentity -ne $true -or $locator.urlLexicallyPhysical -ne $true -or
    $locator.cacheContentMatchesCatalogue -ne $true -or $locator.locatorSameIdentity -ne $true -or
    $locator.missingLocatorUnexpanded -ne $true -or $locator.outsideLocatorUnexpanded -ne $true -or
    $locator.payloadExecuted -ne $false) {
  throw 'Installed OMP locator proof missing or incomplete'
}
$source = Join-Path $ProbeDirectory 'native-source.tar'
git archive --format=tar "--output=$source" $head -- .omp-plugin/marketplace.json plugins/claude-code packages/core/src/config-defaults-v1.json
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
python -I scripts/assemble-omp-native-preview.py --source $source --source-head $head --lock-directory $LockDirectory --lock-sha256 $ExpectedLockSha256 --output $Output --include-windows-payload
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
