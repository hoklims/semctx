# Compare the private native analyzer with Semctx 0.5.3

This experiment compares the released binary with an isolated Rust build
on ordinary TypeScript and JavaScript projects. It never writes to the installed
runtime. Use a disposable public repository for development. Keep the existing
distribution for real work. The native compiler and its SDK are research
inputs governed by the [R0 record](../../../docs/research/rust-ts-r0/README.md).

## Run the comparison

Use Rust 1.95.0, CMake, Git, Python 3.10 or later and the extracted platform archive
from the [0.5.3 release](https://github.com/hoklims/semctx/releases/tag/v0.5.3).
Keep the archive's original runtime directory intact. The SDK build switches
below tell the pinned compiler to use the captured declarations. In PowerShell,
run these commands at the repository root. Supply the actual paths to the
reference CLI and a new directory outside the checkout.

```powershell
$env:GOPORT_LIB_PARSE_SNAPSHOT = '0'
$env:GOPORT_LIB_SNAPSHOT = '0'
$env:SEMCTX_PINNED_RUST_BUILD_INPUT = (Resolve-Path 'packages/rust-analyzer/vendor').Path
cargo +1.95.0 build --release --locked --manifest-path tools/rust-ts-r0/Cargo.toml --bin semctx-r0-probe
$env:SEMCTX_NATIVE_COMPILER_SHA256 = (Get-FileHash -LiteralPath 'tools/rust-ts-r0/target/release/semctx-r0-probe.exe').Hash.ToLowerInvariant()
cargo +1.95.0 build --release --locked --manifest-path rust/app/Cargo.toml --features distribution-windows,native-analysis-preview --bin semctx
cargo +1.95.0 build --release --locked --manifest-path tools/qualification/Cargo.toml --target-dir rust/app/target --bin semctx-qualification
python -B rust/typescript-index/examples/qualify_bundle.py win32-x64 C:\work\rehearsal
$env:SEMCTX_PREVIEW_TEST_BUNDLE = 'C:\work\rehearsal\bin'
cargo +1.95.0 test --release --locked --manifest-path rust/app/Cargo.toml --features distribution-windows,native-analysis-preview --test index_repository verify::native_preview:: -- --test-threads=3
python -B rust/typescript-index/examples/check_ordinary.py --volume --native-cli rust/app/target/release/semctx.exe C:\reference\bin\semctx.exe C:\work\comparison
```

On Linux, export `SEMCTX_PINNED_RUST_BUILD_INPUT` with the absolute
path to `packages/rust-analyzer/vendor`, set both snapshot variables to zero and export the
SHA-256 of the locally built compiler before building the CLI. Omit the
Windows suffix. Use `distribution-unix` in place of `distribution-windows` and
select the `linux-x64` or `linux-arm64` rehearsal target.
The [comparison workflow](../../../.github/workflows/native-analysis-comparison.yml)
checks the pinned 0.5.3 archive separately on Linux x64, Linux ARM64 and Windows x64.
The [required PR check](../../../.github/workflows/ci.yml) includes this
comparison for same-repository `codex/semctx-native-analysis-*` pull
requests. It runs once on the exact head, with one job per target.
The private `index_repository` tests check the rehearsed executable
against the Cargo binary, require the paired MCP executable and refuse a
bundle with the historical companion. CI checks the names and results of
all four tests. The default product suite exercises its own unfiltered
`index_repository` target with the published analyzer.
For the AArch64 comparison only, add `--features native-analysis-arm-sha2`
to the compiler build and use that feature instead of
`native-analysis-preview` for the CLI. This preserves the same SHA-256
inputs and outputs with runtime detection of ARM SHA-2 instructions.
Both private features are disabled in release builds of the product.

The rehearsal runs the 13 CLI and direct MCP journeys with the same command
features as the public package. Its new directory contains two entry points,
the Rust compiler, a case-mode file and the SDK descriptor. Only the test
driver needs Python. The product path excludes Python, Bun, Node and npm.
Review the raw observations and artifact digests in `rehearsal/observations`.
This private run supplies no evidence of host activation or R0 admission.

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
including its Markdown document and workspace membership. Documents
can introduce capabilities, contradictions and decisions. A simple package can
declare uninstalled development dependencies with exact numeric versions.
The booking case compares both the explicit v2 TypeScript selection and
the default scope including the documentation and migration. It checks
the two distinct statements and all five sources of a shared invariant. The
private compiler supplies per-source observations separately from the
merged graph. The original `--batch` output stays unchanged.

The private mixed-graph reader also runs both tasks from the example's
`semctx-bench.json`. It links recorded capabilities, invariants, functions,
tests, documents and migrations. Context preparation requires fresh graph
evidence. The result is a navigation aid and makes no authoritative claim.
Compare two preparations of the same task after removing only the generation
timestamp. Preserve the contradictory notes separately from the recommended
reads and check every recommended source against its evidence.

## Versioned declarations on SQL projects

The private CLI can build or replace the ordinary v1 index for a clean
repository with the default configuration, versioned semantic declarations
and only migrations selected. It uses the canonical Rust SQL projection that
the change and planning readers reconstruct. The stored legacy SQL producer
identifier remains compatible with these readers. No TypeScript program runs
for this selection. The published package still has its original build.

The input check covers the actual migrations in Git and every versioned
semantic source, including verified CRLF checkouts. The working change pointer
is rechecked separately. An edited migration or declaration makes the index
stale. An uncommitted input cannot replace a clean generation. A fresh index
retains the partial coverage warning. This path does not record verification,
replace an attested generation or carry forward an existing baseline.
An ordinary v1 comparison retains both paths of a migration move, even when
the only content edit is in a semantic declaration or TypeScript file.
With a fresh replay, an edit outside the selected sources and versioned
declarations blocks verification and names the uncovered file. Adding a
TypeScript source cannot confer coverage on an excluded file.

The comparison also exercises two different SQL configuration proposals.
The Linux planner must bind its JSON plan to the proposal. When the planner
does not support the request, including on Windows, the private CLI exits
with code 2 before a generic configuration summary can hide the omission.
The test checks that no configuration changed. It never applies a migration.

## Ordinary mixed projects

The private CLI uses `index --json` on v2 glob selections with actual Python
or Rust subjects, including libraries without TypeScript. It captures nested
workspace manifests and resolver inputs and binds them to the published
snapshot. The ordinary limits are 16,384 entries, 1 MiB per file and
32 MiB total (with a dedicated 8 MiB budget for repeated Rust marker
excerpts). The compiler runs with one worker. Ordinary v2 projects with a
selected TypeScript source under a nested `package.json` or `tsconfig.json`
use the same retained workspace inputs even without Python or Rust.
Flat TypeScript projects, JavaScript-only selections and v1 keep their prior
capture rules. A duplicate identity blocks changes in the ambiguous roots.
An unsupported package member pattern also blocks the declaring subtree.
Resolve the conflicting names or use direct paths and one-level member globs,
then run `semctx index` again.

Run `status --json`, `index-health --json` and `verify diff --format json`.
The index inventory is available under `sourceOutcomes` and `limitations`.
A clean snapshot can be fresh while its analysis is incomplete. A missing
inherited configuration is reported against each affected subject. Paired
NodeNext settings require an additional configured program whose imports
agree with the original capture. This supplies structural observations only.
Unowned Cargo sources are unsupported. Conditional symbols do not enter
ordinary facts. Rust parse failures remain selected failures. A TypeScript
syntax error refuses publication and keeps the previous database.

Regular indexing refuses qualified selections, unbound dependencies,
compiler refusals and source drift. The private v2 check reproduces the complete snapshot with the
build-pinned compiler before evaluating its distinct producer identity.
Incomplete coverage must remain visible as a warning or block on a bound range.
See the [private amendment](../../../docs/adr/0034-javascript-static-esm.md).

## Run a partial index on Semctx

Use the integrated private CLI in a clean disposable clone, with all files
and the original v2 configuration. The command `semctx index --allow-partial
--json` selects navigation-only indexing. This private build supports TypeScript,
JavaScript, Markdown, SQL, Python and Rust under v2 glob selection. TypeScript
declaration outlines bind top-level syntax and explicit export names to
source digests. They do not prove executable behavior. Rust uses the existing
pinned Tree-sitter grammar via Wasmtime. Its structural observations retain
unresolved import and call counts and macro limits. Conventional Cargo
targets and unambiguous `mod` declarations establish local ownership. Files
without a proven target retain structural observations with an explicit
limitation. Public type claims exclude test and conditional sources. Multiple
implementation blocks retain their joint identity and source ranges.
Mixed JavaScript and TypeScript projects follow re-exports for test edges.
Invalid inherited configuration is reported even when syntax is available.
Python star imports retain a limitation on imported names. Parse failures remain visible.

The partial source and configuration limit is 32 MiB, or 40 MiB for a Rust
selection with 48 MiB of discovery output. The partial compiler output
limit is 128 MiB and the compiler deadline remains 30 seconds. Ordinary
indexing uses 16,384 entries, 1 MiB per file and 32 MiB total.

Use `status --json`, `index-health --json` and `verify diff --format json`
to check the refusal. These commands must exit 3 for this partial index.
The inventory is visible, the control snapshot is absent and high-risk
operations are unavailable. The partial flag cannot replace an ordinary
index or record verification. Keep it separate from a production checkout.

Partial indexing writes `.semctx/semctx.db` without creating ignore rules.
On a fresh clone, run `git status --short --untracked-files=all` before
and after indexing. If the database appears, leave it untracked. Use a
disposable clone for navigation, or configure the project's local ignore
rules before indexing. Keep tracked configuration and authored files
visible. See [what a fresh checkout writes](#what-a-fresh-checkout-writes).

Run `python -B rust/typescript-index/examples/check_self.py REFERENCE CANDIDATE OUTPUT`
from a clean commit. Use the same binaries as for the ordinary comparison
and a new directory outside the checkout. This creates a disposable clone,
compares both SQLite stores and writes `self.json`. Inspect the raw
diagnostic differences. Equal graph rows do not imply equal parser
diagnostics or authorization to rely on partial coverage.

The same trial then adds `**/*.rs` and `languages.rust = "on"` in the
disposable clone only. It checks every previously stored row, every Rust
source, the deliberate parse failure and the continued refusal of control.
On Windows the ordinary suite checks a range with LF in Git and CRLF on disk.
The working status remains dirty. The range needs a complete second witness
of the same checkout and refuses any unrelated edit.

The published executable, package builder and host paths are unchanged.
The private bundle must not be used to replace files in a user's installation.

## Read the evidence by use case

The alternating performance measurements finish before the mixed suites
start. Two workers then run the regression and task groups in separate
directories with separate environment mappings. Both groups must finish.
Either failure prevents the ordinary receipt. The runner rechecks the
staged program bytes before the remaining serial tests. The usage reader
still checks every expected scenario for omissions and duplicates.

The private comparison workflow writes `usage.json` and a job summary for
each platform. To produce the same view locally, run the ordinary comparison
with `--volume` and put the self-index results in `OUTPUT/self`, then run

```sh
python -B rust/typescript-index/examples/test_usage_report.py
python -B rust/typescript-index/examples/usage_report.py OUTPUT
```

The summary checks the completed scenario names, the hashes of the ordinary
observations, the booking expectations and the revision and executable identities
shared with the self-index. Timing uses the median of four complete sequences.
The cost of verification remains visible even if indexing gets faster.
An interrupted run may still upload diagnostics. It has no complete usage result.
A local working copy carries a dirty marker. Never transfer its results to CI.

The distributed profile still tests reading legacy checkpoints. The native
preview must refuse a fabricated code checkpoint without writing a task.
The distributed profile isolates the unknown-marker assertion. In preview
both synthetic graphs lack a binding, so their refusal alone cannot prove
the cause was an unknown marker. The usual product suite runs the default
profile. The comparison workflow also runs the private profile.
Its positive control indexes a real TypeScript function, prepares a matching
context through the CLI and MCP, then rejects the same request after the stored
analysis is altered. Creating a task frame alone does not demonstrate that a
context was prepared. An expected `BLOCK` checks refusal behavior and leaves the
change blocked. A timeout or internal error cannot satisfy that expectation.

### Optional local project histories

Choose the expected outcomes before running the candidate. Keep the plan and all
project observations outside the checkout. Use trusted local Git repositories
with the intended Semctx v2 configuration committed at both endpoints. Pin the
two commits and choose a function in a changed file. A plan is a nonempty JSON
array. An entry for an expected warning looks like this.

```json
[{
  "name": "billing",
  "root": "/absolute/path/to/local/repo",
  "base": "0123456789abcdef0123456789abcdef01234567",
  "head": "123456789abcdef0123456789abcdef012345678",
  "symbol": "invoiceTotal",
  "path": "src/billing.ts",
  "verdict": "WARN",
  "rule": "analysis_scope_incomplete",
  "requiredTests": ["test/billing.test.ts"]
}]
```

For `PASS`, set `rule` to `null`. For `BLOCK` or `WARN`, supply the intended
rule. When a project needs its generated `.svelte-kit/tsconfig.json`, pin that
file with `svelteConfigSha256`. Use a new destination for each invocation.
The plan digest excludes only the local `root` field. Remove that field for
offline reporting. The two commits, expected outcomes and generated input
identity stay bound. Report generation checks the producer files against
their SHA-256 digests. The self-index always uses a clean source revision,
even when the executable came from a locally modified checkout.

```sh
python -B rust/typescript-index/examples/check_projects.py --cli CLI --plan PLAN.json --output FIELD.json --jobs 2
python -B rust/typescript-index/examples/usage_report.py OUTPUT --projects FIELD.json --plan PLAN.json --output USAGE.json
```

The first command works on disposable clones. It records the actual diff,
coverage, the first recommended source, evidence links, the CLI result,
freshness after context creation and agreement with a fresh MCP process.
Local Git excludes do not travel with a clone. If generated context packs
make the next operation stale, retain the failure. A comparison using
versioned setup rules belongs to a separately identified project plan.
The report includes the number of linked tests. Zero means no coverage link
was established. It says nothing about whether the project's tests passed.

With no project plan the summary states that external projects were not run.
With a plan, a failed project produces a report and exit code 1. Incomplete
or inconsistent observations make the summary exit 2. A successful replay
requires zero untracked files after CLI publication and a clean Git status
after MCP. It does not grant R0 credit, release authorization or a required
CI result.

### What a fresh checkout writes

The private preview can create a local `.semctx/.gitignore` after the first
successful ordinary v2 `globs-v1` index. This applies to a workspace with
only the tracked config and the newly created untracked database. An existing
workspace, local policy, staged deletion or already ignored database prevents
this initialization. It never rewrites an existing file, the repository's
root rules or Git configuration. Partial and recording runs do not install it.

The rules reserve the local ignore file itself, the SQLite database and
its journal, WAL and SHM files, and direct children of `context-packs` named
`task_<eight hex digits>.json` or `.md`. Store authored notes elsewhere.
Names in this namespace are local even if a future pack has yet to be
generated. Tracked edits, other file names and same-named directories stay
visible. Projects that manage specific exceptions for individual pack IDs
should supply their own `.semctx/.gitignore` before the first index.
Git applies the checkout's case rules. With `core.ignorecase=true`, the
reserved names also cover case variants such as `Task_ABCDEF01.MD` and
`SEMCTX.DB`. With it set to false, the rules match lowercase names only.
The initializer does not change this setting.

To check the behavior, run the `typescript` case in `check_mixed_tasks.py`.
It exercises two task IDs through both interfaces, checks Git cleanliness
and verifies that unrelated files and invalid control state block reuse.
