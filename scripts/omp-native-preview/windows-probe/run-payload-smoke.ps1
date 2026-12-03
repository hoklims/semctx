param(
  [Parameter(Mandatory)][string]$LockDirectory,
  [Parameter(Mandatory)][string]$ExpectedLockSha256,
  [Parameter(Mandatory)][string]$ProbeDirectory,
  [Parameter(Mandatory)][string]$Payload,
  [Parameter(Mandatory)][string]$Node,
  [Parameter(Mandatory)][string]$NpmCli
)
$ErrorActionPreference = 'Stop'
if ($env:RUNNER_OS -cne 'Windows' -or $env:RUNNER_ARCH -cne 'X64') { throw 'Windows x64 runner required' }
if ((& $Node --version).Trim() -cne 'v22.12.0' -or $LASTEXITCODE -ne 0) { throw 'Unexpected Node' }
if ((& $Node $NpmCli --version).Trim() -cne '10.9.0' -or $LASTEXITCODE -ne 0) { throw 'Unexpected npm' }
$consumer = Join-Path $ProbeDirectory 'offline-consumer'
New-Item -ItemType Directory -Path $consumer -ErrorAction Stop | Out-Null
Copy-Item -Path (Join-Path $LockDirectory '*') -Destination $consumer
$lock = Join-Path $consumer 'package-lock.json'
if ((Get-FileHash -LiteralPath $lock -Algorithm SHA256).Hash.ToLowerInvariant() -cne $ExpectedLockSha256) {
  throw 'Selector lock digest mismatch'
}
Push-Location -LiteralPath $consumer
try {
  & $Node $NpmCli ci --offline --ignore-scripts --no-audit --no-fund
  if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}
finally { Pop-Location }
$installed = Join-Path $consumer 'node_modules/semctx-native-preview-win32-x64'
$git = (Get-Command 'git.exe' -CommandType Application | Select-Object -First 1).Path
$omp = Join-Path $ProbeDirectory 'omp-windows-x64.exe'
$receipt = Join-Path $ProbeDirectory 'native-payload-smoke-receipt.json'
python -E -s (Join-Path $PSScriptRoot 'qualify-omp-win32-payload-smoke.py') --omp $omp --git $git --payload $Payload --installed-npm $installed --out $receipt
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
Get-Content -LiteralPath $receipt
