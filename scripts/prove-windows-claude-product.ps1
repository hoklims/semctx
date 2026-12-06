param(
    [Parameter(Mandatory = $true)][string]$ProductDirectory,
    [Parameter(Mandatory = $true)][string]$ClaudeArchive,
    [Parameter(Mandatory = $true)][string]$Checkout,
    [Parameter(Mandatory = $true)][string]$SourceHead,
    [Parameter(Mandatory = $true)][string]$ArchiveSha256,
    [Parameter(Mandatory = $true)][string]$ReceiptSha256,
    [Parameter(Mandatory = $true)][string]$Output,
    [ValidateSet('github-runner', 'offline-guest')][string]$Mode = 'github-runner'
)
$ErrorActionPreference = 'Stop'
if (-not $IsWindows -or [Runtime.InteropServices.RuntimeInformation]::OSArchitecture -ne 'X64') { throw 'Expected Windows x64' }
$archives = @(Get-ChildItem -LiteralPath $ProductDirectory -Filter 'semctx-*.tgz' -File)
if ($archives.Count -ne 1) { throw 'Expected one product archive' }
if (Test-Path -LiteralPath $Output) { throw 'Expected a new receipt file' }
$receipt = Join-Path $ProductDirectory 'product-receipt.json'
$git = (Get-Command git.exe).Source
$node = (Get-Command node.exe).Source
$python = (Get-Command python.exe).Source
$head = (& $git -C $Checkout rev-parse --verify HEAD).Trim()
if ($LASTEXITCODE -or $head -cne $SourceHead) { throw 'Checkout has no exact head' }
$scratch = (New-Item -ItemType Directory -Path (Join-Path ([System.IO.Path]::GetTempPath()) "semctx-claude-product-$([Guid]::NewGuid().ToString('N'))")).FullName
try {
    $hostFiles = (New-Item -ItemType Directory -Path (Join-Path $scratch 'hosts')).FullName
    $digest = [System.Security.Cryptography.SHA512]::Create()
    try {
        $stream = [System.IO.File]::OpenRead((Resolve-Path -LiteralPath $ClaudeArchive).ProviderPath)
        try { $actual = [Convert]::ToBase64String($digest.ComputeHash($stream)) }
        finally { $stream.Dispose() }
    }
    finally { $digest.Dispose() }
    if ($actual -cne 'vZXu2GKE+ei47JmR37yIE66JmZfyoIhBvkoAAwjWj/dUTztV+GnLZORG9kKCHxwTIN2Wa9A77LowJ0/CIJ06Sg==') {
        throw 'Claude archive SHA512 mismatch'
    }
    & (Join-Path $env:SystemRoot 'System32/tar.exe') -xzf $ClaudeArchive -C $hostFiles package/claude.exe
    if ($LASTEXITCODE) { throw 'Claude member extraction failed' }
    $catalogue = Join-Path $scratch 'catalogue'
    & $python -I (Join-Path $Checkout 'scripts/assemble-native-plugin-marketplace.py') --host claude --checkout $Checkout `
        --package $archives[0].FullName --receipt $receipt --head $head --archive-sha256 $ArchiveSha256 `
        --product-receipt-sha256 $ReceiptSha256 --output $catalogue
    if ($LASTEXITCODE) { throw 'Product marketplace assembly failed' }
    $proof = Join-Path $scratch 'proof'
    & $python -E -s -B (Join-Path $Checkout 'packages/mcp-server/test/claude-stock-native-marketplace-witness.py') `
        --marketplace (Join-Path $catalogue 'marketplace') --archive-receipt $receipt --source-head $head `
        --product-archive-sha256 $ArchiveSha256 --product-receipt-sha256 $ReceiptSha256 `
        --claude (Join-Path $hostFiles 'package/claude.exe') --node $node --windows-git $git --windows-mode $Mode --out $proof
    if ($LASTEXITCODE) { throw 'Stock Claude replay failed' }
    [System.IO.File]::Copy((Join-Path $proof 'receipt.json'), [System.IO.Path]::GetFullPath($Output), $false)
}
finally {
    Remove-Item -LiteralPath $scratch -Recurse -Force
}
