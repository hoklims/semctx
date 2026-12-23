# Run and inspect the Rust gates

The internal gates are Rust tools; the published Semctx product and its CLI/MCP contracts are
unchanged. Rust 1.95.0, Cargo, Bun 1.4.3, Python and the pinned quality tools are development
prerequisites. Ripgrep is required by the portable source-fallback scenarios. The toolchain file pins Rust. Install JavaScript dependencies with
`bun install --frozen-lockfile` and quality tools from `requirements-quality.txt`.

## Local verification

```sh
cargo test --manifest-path tools/gates/Cargo.toml --locked
cargo test --manifest-path tools/qualification/Cargo.toml --locked
cargo fmt --manifest-path tools/gates/Cargo.toml --check
cargo fmt --manifest-path tools/qualification/Cargo.toml --check
cargo clippy --manifest-path tools/gates/Cargo.toml --locked --all-targets -- -D warnings
cargo clippy --manifest-path tools/qualification/Cargo.toml --locked --all-targets -- -D warnings
bun run verify:pr
```

The canonical command executes Rust, checks both native tools and discovers product test crates.
The old `scripts/verify-pr.ts` path forwards to it for
existing contributor integrations; its exported legacy functions remain differential fixtures.
Stage intended new files before verification. `--skip-diff` omits only diff hygiene.
The release command `verify-release-group` partitions that same inventory into
four Bun shards, native tools and native product workspaces. Group one also runs
quality, documentation, compatibility, Python and plugin checks. A group result
only covers its assigned commands. Each platform build verifies all six artifacts
against the tag commit before compilation. See [ADR 0031](../adr/0031-change-scoped-ci-gates.md).

Clippy denies `unwrap` and `expect` in production. The root `clippy.toml` uses
[Clippy's test option](https://doc.rust-lang.org/clippy/lint_configuration.html#allow-unwrap-in-tests)
to permit `unwrap` inside test functions and `cfg(test)` modules or crates. Standalone fixture
binaries use narrowly scoped `expect` lint attributes with explicit reasons; Clippy reports an
unfulfilled expectation when an exception becomes unnecessary.
Both tool manifests also deny `too_many_lines` and `excessive_nesting`: the root configuration
limits functions to 100 Clippy-counted lines and block nesting to five levels. These targeted
checks follow [Clippy’s documented alternatives to its complexity score](https://clippy.rust-lang.org/rust-1.95.0/index.html#cognitive_complexity).

## Counted TS7 tools

The extraction and semantic C oracles run as experimental tools. They cannot
supply a missing product test. Each package must execute at least one test,
with no failed, ignored, measured or filtered cases across its targets.
The remaining product workspaces still have to pass the independent product
group for release. Local verification uses the same oracle checks without
requesting a GitHub envelope.

PR verification requires one report per oracle on both Ubuntu x64 and
Windows x64. The final job checks the four reports against
the plan and the current repository, workflow run and attempt. The runner
label comes from the matrix and must agree with the executable's platform.
An upload after failure preserves available diagnostics. It cannot change
a failed producer into a successful verification. Receipts rely on the CI
trust boundary. Content hashes alone cannot authenticate execution.

Use **Re-run all jobs** when retrying a failed PR run. A partial retry can
leave receipts from different attempts. The required job refuses those
receipts even when each one individually reports success.

## Plans and lane receipts

Build the engine with `cargo build --manifest-path tools/gates/Cargo.toml --locked --release`.
The executable is `target.noindex/release/semctx-gates`, with `.exe` on Windows (or under
`$CARGO_TARGET_DIR/release` when overridden). Use a clean
candidate checkout and an output directory outside the repository, or an already ignored one:

```text
semctx-gates ci-plan --root REPO --base BASE_SHA --head HEAD_SHA --output PLAN.json
semctx-gates ci-run --root REPO --plan PLAN.json --lane ZERO_BASED_INDEX --receipt RECEIPT.json
semctx-gates aggregate --root REPO --plan PLAN.json --receipts RECEIPTS_DIRECTORY
semctx-gates rust-test --root REPO
```

`ci-plan` also prints the JSON plan. The matrix carries the lane id, index, OS, profile, targets,
worker smoke and shard. `ci-run` only executes a lane on its declared native OS and emits failed
evidence when it cannot complete. Receipts contain their bounded stdout/stderr traces inline;
the receipt directory must contain exactly the planned JSON receipts, with no foreign files.
Aggregation rechecks source cleanliness, identities, action inventories, outputs and digests.

Live child progress and START messages are emitted only when stderr is a terminal.
With redirected stderr (including CI pipes), the supervisor captures child output exclusively;
lane receipts retain the bounded bytes, counts and hashes. An unread logging pipe therefore
cannot prevent the process deadline from being enforced. After supervision, `verify-pr`
always emits one bounded FAIL summary with the action label, outcome kind and exit code,
including when stderr is redirected; child output stays captured and the original failure
status is preserved. Interactive terminal writes and consumers which stop reading the final
stdout document or final stderr summary are outside the capture deadline guarantee.

After process-tree termination, pipe readers have a 500 ms EOF grace. POSIX read ends are
nonblocking, so a descendant which calls `setsid()` or changes process group cannot hold a
reader indefinitely: unfinished captures are cancelled, their readers close, and the result
is refused as incomplete. The final reader join has a further 500 ms bound. Qualification
CLI and MCP use the same finalization primitive and refuse incomplete capture. This is
process lifecycle control, not OS confinement: an escaped POSIX descendant may survive;
these tools do not claim to terminate arbitrary processes outside their owned group.

MCP validates JSON-RPC envelopes in wire order through shutdown, including output after the
last useful response and behind a notification backlog. Only the outstanding request's single
response is accepted; unsolicited or duplicate responses and invalid envelopes refuse
qualification. Valid notifications remain accepted during final draining.

`rust-test` discovers tracked Cargo manifests for the native product, resolves their workspace
owners with Cargo, and executes each product member once with its workspace's tracked lock. The two tools above
are tested separately. New product crates cannot disappear behind a fixed allowlist; an absent
port is reported as `no_product`, and a crate compiled without tests remains unqualified.

GitHub downloads the original plan and all receipts into `RUNNER_TEMP`. The stable required
result additionally depends on native Rust tests and actual artifact qualification on Ubuntu
and Windows. `skipped`, `cancelled` and failed producers do not satisfy it.

## Actual artifact qualification

Use the exact gate plan for the candidate commit. Build one distribution per OS with
the commands used by the product job. Use absolute paths outside the checkout for
the plan, distribution root and reports. Choose a new report directory per OS.

~~~text
bun scripts/build-native-product.ts ABS_ROOT/OS_CELL --plan PLAN.json
cargo build --manifest-path tools/qualification/Cargo.toml --locked --release
semctx-qualification --cli CLI_EXE --mcp MCP_EXE --runtime native --out REPORTS_DIRECTORY/OS_CELL --plan PLAN.json --os OS_CELL
~~~

Replace OS_CELL with `ubuntu-latest` on Linux or `windows-latest` on Windows.
Use the freshly built harness from `target.noindex/release` (or `$CARGO_TARGET_DIR/release`).
CLI_EXE and MCP_EXE refer to `semctx` and `semctx-mcp` in that distribution's
`bin` directory, with the `.exe` suffix on Windows. The harness runs the real
executables in disposable repositories and retains raw observations.

Collect both report directories under REPORTS_DIRECTORY. Supply the original
candidate builds independently under ABS_ROOT, each with its own
`OS_CELL/artifact-manifest.json`, then verify the complete set.

~~~text
semctx-qualification verify --reports REPORTS_DIRECTORY --plan PLAN.json --runtime native --native-artifacts ABS_ROOT
~~~

Each manifest carries schema version 1, the exact `plan_id` and confined relative
`cli` and `mcp` paths. The verifier checks each report against its own platform's
executables and support files. Missing or extra distributions, altered artifacts
and unexpected scenarios fail verification. This checks native entry points.
It provides no general language qualification or evidence of installed host
activation. No paid model session is launched.

## Background inventory and external obligations

`python -B scripts/verify-index-routing.py --inventory` prints the discovered/classified tests.
The normal command executes every portable case for the current OS and writes a structured
report. The inventory is checked against discovery so a new test cannot silently disappear.
Selected failures, runtime skips, expected failures and malformed discovery fail verification.
The original four host-binding/recovery regressions are mandatory.

The bundled suite also contains checks of files belonging to the maintainer's private Codex or
Claude installation, plus optional installed Graphify probes. Those are reported individually
as external, unqualified obligations. Native Windows-only tests are identified separately when
running on another OS. None is counted as a portable pass. This is not proof that an installed
host's hooks are trusted or that its worker is active.

## Boundaries and performance

There is no positive test-result cache and no signature on these receipts. Content hashes are
integrity checks. The current repository workflow remains part of the trust boundary; it is not
an immutable independently hosted verifier. See [ADR 0037](../adr/0037-rust-gates-and-qualified-evidence.md).

Quality runs once in the contract lane. Runtime integration checks and worker equivalence run
once per applicable OS, while all selected test shards remain required. In PR and `main` CI
(`.github/workflows/ci.yml` + `scripts/ci-classify.mjs`), Bun suites partition into six full Ubuntu
shards (`1/6`..`6/6`) and, whenever Windows verification is active, three Windows OS-boundary
shards (`1/3`..`3/3`) executing the configured 74 OS-boundary files via
`scripts/ci-run-os-boundaries.mjs`. The maintained list lives in
[`tools/gates/src/os_boundaries.rs`](../../tools/gates/src/os_boundaries.rs); it does not discover
future OS-sensitive tests automatically.

Pre-merge Windows verification (`windows-latest` in `os_matrix`, plus the three Windows
OS-boundary Bun shards when `run_bun` is active) runs automatically on `push` to `main`,
`workflow_dispatch`, CI/toolchain edits, and any PR touching Windows-specific or OS-boundary paths
(such as `*.ps1` scripts including `scripts/install.ps1`, paths containing `windows` as a
filename/segment token, `rust/app/src/anchored_local_read*`,
`rust/app/src/cli_control/input_file.rs`, `rust/app/src/cli_control/bind_scope*`,
`rust/app/src/semantic_slice/bind_scope.rs`, `rust/index-write/`, `rust/verification-state/`,
`rust/git-observation/`, `rust/index-publication/`, `rust/mcp-root/`,
`tools/gates/src/os_boundaries.rs`, `tools/gates/src/process.rs`, packaging/build/installer scripts
and their tests (`scripts/test/direct-installers.test.ts`, `scripts/test/cli-launcher-cache.test.ts`),
and core TypeScript path/process/workspace boundary files). Purely documentation or non-Windows PRs
stay Ubuntu-only to preserve the ADR 0031 latency reduction.

On same-repository PRs, the `native-preview` comparison matrix (called via GitHub's self-repository
reference `$/.github/workflows/native-analysis-comparison.yml`) is required whenever either the
branch name starts with `codex/semctx-native-analysis-` or the PR diff touches
`rust/typescript-index/`, `rust/app/src/index_repository/verify/native_preview*`,
`rust/app/tests/index_repository/verify/native_preview*`, `rust/app/tests/mcp_native_preview.rs`,
`rust/app/src/index_repository/backend.rs`, or `.github/workflows/native-analysis-comparison.yml`.

For local `semctx-gates ci-plan` receipts and release verification, unknown impact, dependency
manifests, missing targets, and shared plugin changes retain full fallback.
Boundary files must be committed regular blobs (`100644`/`100755`) and physical regular files;
affected consumer targets must be committed trees and physical directories. Symlinks, missing
entries and failed or malformed Git tree inspection retain full fallback, including Git symlinks
materialized as regular files on Windows. Repository-relative ancestors must also be physical
directories without links or reparse points. Product junction/link tests belong to the inventory;
demo/proof scripts and analyzer fixtures are separate classes.
Native Rust tests and artifact qualification remain required on Linux and Windows whenever Windows
verification is active (including every `push` to `main`, `workflow_dispatch`, and Windows/OS-boundary PR).

The Ubuntu scheduling weights use `scripts/ci-test-timings-linux.json`; their historical source
and limits are recorded in [ADR 0031](../adr/0031-change-scoped-ci-gates.md). Refresh that file on
a Linux runner with Bun's `--timings=scripts/ci-test-timings-linux.json --update-timings` flags
and the complete `packages apps plugins scripts` test roots. Every shard of one OS must read
the same committed snapshot. Weights affect scheduling, not membership or result reuse.

Compare the actual obligations before interpreting runtime: compilation, fixtures, platform
coverage and execution costs are distinct. A change to the gate itself selects full fallback;
its CI latency does not measure the reduced product profile. No numerical speedup is claimed
without an observed candidate execution.

## Parallel worktree build optimizations

`.cargo/config.toml` configures every Cargo manifest in a worktree to share
`<worktree>/target.noindex` (`build.target-dir = "target.noindex"`, automatically excluded from
macOS Spotlight indexing), `build.jobs = 6` (override with `CARGO_BUILD_JOBS`), and
`build.rustc-wrapper = "scripts/rustc-wrapper"`.

### Canonical local commands

Scope checks to the affected manifest and package, and keep the Clippy flags identical across
every invocation so Cargo does not invalidate shared dependency fingerprints:

```sh
cargo test --manifest-path rust/<crate>/Cargo.toml --package <package> --locked
cargo clippy --manifest-path rust/<crate>/Cargo.toml --locked --all-targets -- -D warnings
```

The `dev` profile in `.cargo/config.toml` sets `debug = 0`, `[profile.dev.package."*"]`
`opt-level = 1`, and `[profile.dev.package.sha2]` `opt-level = 3`, while keeping incremental
compilation enabled and `strip` disabled.

### `rustc-wrapper`, seeding, pruning, and Git hooks

- **`scripts/rustc-wrapper`**: completely inactive when `CI` is set (CI workflows also set
  `RUSTC_WRAPPER=""` for Linux and Windows parity). Locally on Unix:
  - Uses `sccache` when found on `PATH` for non-incremental compilations only (skipped when any
    argument matches `incremental=` or when `SEMCTX_SCCACHE=0`).
  - Caps simultaneous `rustc` compilations machine-wide across worktrees via a FIFO `flock` queue
    under `${SEMCTX_STATE_DIR:-~/.semctx/state}/rustc-slots` (`SEMCTX_RUSTC_SLOTS`, default `8`,
    `0` disables; Cargo probes without `--crate-name` bypass the queue). The lock FD is inherited
    across `exec` so the kernel releases it on exit or `SIGKILL`. Unwritable state directories fall
    back to uncapped execution.
  - On native Windows outside CI, set `RUSTC_WRAPPER=""` because the Unix wrapper relies on POSIX
    `flock`.
- **APFS Copy-on-Write worktree seeding** (`bun run worktree:setup` or `bun run rust:seed`):
  runs `semctx-gates seed-target` (built in `${SEMCTX_STATE_DIR:-~/.semctx/state}/xtask-target` so
  it never creates or locks `<worktree>/target.noindex/debug`), which clones `target.noindex/debug`
  (plus `.rustc_info.json` and `CACHEDIR.TAG`) with `cp -cpR` from the closest compatible sibling
  worktree that has a completed `semctx` fingerprint (`dep-*`), holds a non-blocking shared lock on
  the source `.cargo-lock`, aligns file/directory `mtime`s against Git state so only the diff
  recompiles, and never fails setup (`SEMCTX_SEED_TARGET=0` disables; inactive in CI and outside
  macOS APFS).
- **Artifact retention** (`bun run rust:prune`, or `cargo xtask prune-target` with an external
  `CARGO_TARGET_DIR`): runs `semctx-gates prune-target` with `--keep-newest` (follows Cargo's
  fingerprint graph), `--cap-gb <N>` (LRU cap on `incremental/`, default `4`), `--max-age-days <N>`,
  `--all-worktrees`, and `--dry-run`, skipping profiles with an active `.cargo-lock`.
- **Git hooks** (`.githooks/pre-commit`, `.githooks/pre-push`): opt-in via
  `git config --local core.hooksPath .githooks`. `pre-commit` runs whitespace/conflict checks
  and `cargo fmt --check` only for manifests with staged `.rs` files; `pre-push` performs no
  compilation.

### Excluded mechanisms

- **`.config/nextest.toml`**: omitted because `cargo-nextest` is not used; `tools/gates` and
  `scripts/ci-rust-product-test.mjs` require standard `libtest` output.
- **`cargo-hakari`**: omitted because the repository uses independent per-crate manifests and
  lockfiles rather than a single root Cargo workspace, and `rust_workspace.rs` requires every
  product crate to execute passing tests.
- **Shared DB test-slot lock**: omitted because Rust tests use isolated temporary SQLite
  directories with no shared local database or service.
