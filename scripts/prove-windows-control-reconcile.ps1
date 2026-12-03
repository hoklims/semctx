param([Parameter(Mandatory=$true)][string]$Binary)
$ErrorActionPreference = 'Stop'
if ((& bun --version) -ne '1.4.3') { throw 'Bun 1.4.3 is required' }
$binaryPath = (Resolve-Path $Binary).Path
$cases = @('reconcile-clean','unknown-profile','missing-scope','bad-step','wrong-binding',
  'valid-add','valid-delete','valid-references','reconcile-catalogue',
  'same-root-alias','large-valid','missing-workspace','mismatch-after-pin','process-bound')
$witness = 'packages/mcp-server/test/control-reconcile-diff-witness.ts'
try {
  foreach ($era in @('legacy','modern')) {
    foreach ($case in $cases) {
      Remove-Item Env:SEMCTX_CONTROL_RECONCILE_DIFF_NATIVE -ErrorAction SilentlyContinue
      $env:SEMCTX_CONTROL_RECONCILE_DIFF_FIXTURE = Join-Path $env:TEMP ([guid]::NewGuid().ToString())
      $reference = @(& bun $witness $era $case)
      if ($LASTEXITCODE -ne 0) { throw "Bun failed $era $case" }
      $env:SEMCTX_CONTROL_RECONCILE_DIFF_NATIVE = $binaryPath
      $candidate = @(& bun $witness $era $case)
      if ($LASTEXITCODE -ne 0) { throw "Rust failed $era $case" }
      if (($reference -join "`n") -cne ($candidate -join "`n")) { throw "Mismatch $era $case" }
      Write-Output "$era $case"
    }
  }
} finally {
  Remove-Item Env:SEMCTX_CONTROL_RECONCILE_DIFF_NATIVE -ErrorAction SilentlyContinue
  Remove-Item Env:SEMCTX_CONTROL_RECONCILE_DIFF_FIXTURE -ErrorAction SilentlyContinue
}
