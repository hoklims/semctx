# Git Bash runs the stress test with the Node launcher produced by bun run cli:build.
# Set $env:KEEP = '1' to keep the temporary repository.
$sh = Join-Path $PSScriptRoot 'semantic-stress-test.sh'
$bash = Get-Command bash -ErrorAction SilentlyContinue
if (-not $bash) { Write-Host 'bash not found on PATH. Install Git for Windows (it provides bash).'; exit 1 }
& $bash.Source $sh @args
exit $LASTEXITCODE
