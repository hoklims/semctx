# Compare the private native analyzer with Semctx 0.5.3

This experiment uses the release CLI and an ordinary native TypeScript and
JavaScript producer in a temporary directory. It never writes to the installed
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
cargo +1.95.0 build --release --locked --manifest-path rust/typescript-index/Cargo.toml --example native_companion
python -B rust/typescript-index/examples/compare_native.py C:\reference\bin\semctx.exe C:\work\comparison
```

On Linux and macOS, export the two variables with the same values. Use the
platform executable without the Windows suffix. The comparison records both
process outcomes, raw reports, timings and artifact digests. It exits with
code 1 if any graph, report, freshness verdict or exit sequence differs.
Inspect `comparison.json` and the per-case output. Time measurements are
single runs with an empty index, with the reference first.

Pass `--volume` to append four pairs on a 150-file synthetic project.
Every pair uses a fresh index for each arm. The order alternates and each
report must identify the edit to `m040`. Compare the median times for
index and verify separately. All nine small cases still run.

## What this exercises

The private example occupies the existing analysis executable slot in the
temporary fixture. It invokes only the pinned Rust compiler and reads the
TypeScript 5.9.3 declaration data. No Bun or Node executable is available on
the test path. The compiler identifies its own dialect. The adapter checks
the discovery request, source and SDK reads, subject inventory, graph, roles
and capture again before returning the result. It also accepts the CLI's
materialized Git base directories, which lack their own configuration.

Ordinary v1 and v2 projects with a small, closed set of TS and JS sources
are in scope. The preview refuses qualified selection, other selected
languages, declarations, multi-package workspaces, unsupported project
settings, diagnostic-bearing batches and source drift. A single worker is
used. For version 2, the product's capability check still rejects experimental
producer identities. No code in this example installs the preview, changes
that policy or establishes qualification.

The published executable, package builder and host paths are unchanged.
The private bundle must not be used to replace files in a user's installation.
