# Compare the private native analyzer with Semctx 0.5.3

This experiment compares the released binary with an isolated Rust build
on ordinary TypeScript and JavaScript projects. It never writes to the installed
runtime. Use a disposable public repository for development. Keep the existing
distribution for real work. The native compiler and its SDK are research
inputs governed by the [R0 record](../../../docs/research/rust-ts-r0/README.md).

## Run the comparison

Use Rust 1.95.0, Git, Python 3.10 or later and the extracted platform archive
from the [0.5.3 release](https://github.com/hoklims/semctx/releases/tag/v0.5.3).
Keep the archive's original runtime directory intact. The SDK build switches
below tell the pinned compiler to use the captured declarations. In PowerShell,
run these commands at the repository root. Supply the actual paths to the
reference CLI and a new directory outside the checkout.

```powershell
$env:GOPORT_LIB_PARSE_SNAPSHOT = '0'
$env:GOPORT_LIB_SNAPSHOT = '0'
cargo +1.95.0 build --release --locked --manifest-path tools/rust-ts-r0/Cargo.toml --bin semctx-r0-probe
$env:SEMCTX_NATIVE_COMPILER_SHA256 = (Get-FileHash -LiteralPath 'tools/rust-ts-r0/target/release/semctx-r0-probe.exe').Hash.ToLowerInvariant()
cargo +1.95.0 build --release --locked --manifest-path rust/app/Cargo.toml --features native-analysis-preview --bin semctx
python -B rust/typescript-index/examples/check_ordinary.py --volume --native-cli rust/app/target/release/semctx.exe C:\reference\bin\semctx.exe C:\work\comparison
```

On Linux and macOS, set both snapshot variables to zero and export the
SHA-256 of the locally built compiler before building the CLI. Omit the
Windows suffix. The [comparison workflow](../../../.github/workflows/native-analysis-comparison.yml)
uses the native binaries for each host and checks the published archive.
For the AArch64 comparison only, add `--features native-analysis-arm-sha2`
to the compiler build and use that feature instead of
`native-analysis-preview` for the CLI. This preserves the same SHA-256
inputs and outputs with runtime detection of ARM SHA-2 instructions.
Both private features are disabled in release builds of the product.

Inspect `comparison.json` and the per-case output. The eight valid cases
must match the reference on graph, discovery, analysis, workspace, ledger
decisions, unresolved references, freshness, exit codes and change reports.
The malformed source must produce a specific parse diagnostic and no index.
The reference's historical PASS stays visible as a difference. Further
checks cover previous index preservation, staged edits, repair, compiler
and SDK replacement and refusal of qualified selection. Only a successful
ordinary run writes `ordinary-contract.json`.

For strict historical equality, run `compare_native.py` with the same
arguments and a new output directory. It returns 1 for any difference,
including the deliberate refusal. To reproduce the earlier adapter experiment,
build the `native_companion` example in release mode in `rust/typescript-index`
and omit `--native-cli` when running that comparator. This earlier experiment
uses the same application binary on both sides.

Pass `--volume` to append four pairs on a 150-file synthetic project.
Every pair uses a fresh index for each arm. The order alternates and each
report must identify the edit to `m040`. Compare the median times for
index and verify separately. All nine small cases still run.

## What this exercises

The integrated build links the adapter into the CLI and has no separate
`semctx-typescript-indexer`. It invokes only the pinned Rust compiler and reads the
TypeScript 5.9.3 declaration data. No Bun or Node executable is available on
the test path. The compiler identifies its own dialect. The adapter checks
the discovery request, source and SDK reads, subject inventory, graph, roles
and capture again before returning the result. It also accepts the CLI's
materialized Git base directories, which lack their own configuration.

Ordinary v1 and v2 projects with a small, closed set of TS and JS sources
are in scope. The v1 comparison also includes the full consumer example,
including its plain Markdown document and workspace membership. Documents
with additional semantic relationships are refused. A simple package can
declare uninstalled development dependencies with exact numeric versions.
The booking case retains all files and compares the explicit v2 TypeScript
selection, including two distinct statements for a shared invariant. The
full default selection must stop on the unsupported SQL migration. The
private compiler supplies per-source observations separately from the
merged graph. The original `--batch` output stays unchanged.
The preview refuses qualified selection, other selected languages,
declarations, multi-package workspaces, unsupported project
settings, diagnostic-bearing batches and source drift. A single worker is
used. The private v2 check reproduces the complete snapshot with the
build-pinned compiler before evaluating its distinct producer identity.
Incomplete coverage must remain visible as a warning on a bound range.
See the [private amendment](../../../docs/adr/0034-javascript-static-esm.md).

The published executable, package builder and host paths are unchanged.
The private bundle must not be used to replace files in a user's installation.
