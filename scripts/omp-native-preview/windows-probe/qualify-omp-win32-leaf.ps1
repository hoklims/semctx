param([Parameter(Mandatory)][string]$Scratch)
$ErrorActionPreference = 'Stop'
if (!$IsWindows -or [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture -ne 'X64') {
  throw 'Windows x64 is required'
}
if (Test-Path -LiteralPath $Scratch) { throw 'Qualification scratch must start absent' }
$null = New-Item -ItemType Directory -Path $Scratch
$hostExe = Join-Path $Scratch 'omp-windows-x64.exe'
$sha256 = '1d79871ab1aa0dea517ef8ecb7b4d9170c6ce24e0c54ef8319b58de824f6a66f'
Invoke-WebRequest -Uri 'https://github.com/can1357/oh-my-pi/releases/download/v18.1.11/omp-windows-x64.exe' `
  -MaximumRedirection 5 -TimeoutSec 120 -OutFile $hostExe
if ((Get-FileHash -LiteralPath $hostExe -Algorithm SHA256).Hash.ToLowerInvariant() -cne $sha256) {
  throw 'Pinned OMP asset hash mismatch'
}
$git = (Get-Command 'git.exe' -CommandType Application | Select-Object -First 1).Path
& python (Join-Path $PSScriptRoot 'qualify-omp-win32-leaf.py') --omp $hostExe --git $git --out (Join-Path $Scratch 'receipt.json')
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
