# Rust indexing candidate for #347

This page documents the bounded Rust profile on the #347 parity branch. Public support remains contingent on integrated exact-head CI and the remaining boundaries recorded below. The accepted [bounded Rust profile](../adr/0038-bounded-rust-plane-a-profile.md) authorizes explicit selection, structural source facts and conditional navigation for an already trusted repository and toolchain. It does not grant negative completeness or Rust qualification under the current TS/ESM profile ([ADR 0035](../adr/0035-qualified-static-analysis-admission.md)).

## Shipped architecture vs private feature gates

The shipped CLI and MCP binaries produced by [build-native-product.ts](../../scripts/build-native-product.ts) compile `rust/app` with `distribution-unix` (Linux/macOS) or `distribution-windows` (Windows) and colocate the `semctx-typescript-indexer` companion (`packages/app-services/src/native-analysis.ts`) together with `bin/rust-parser/web-tree-sitter.wasm` and `bin/rust-parser/tree-sitter-rust.wasm`.

Private Cargo feature gates in `rust/app/Cargo.toml` — `native-analysis-preview`, `rust-index-preview`, and `rust-ordinary-record-preview` — are development and comparison builds only. They are not enabled in the shipped `distribution-*` binaries.

## Configure and run

Rust requires a version 2 `globs-v1` project configuration. Include `.rs` files, exclude `**/target/**`, and set `languages.rust` to `on`. Version 1 does not select Rust. Setting `languages.rust` to `off` disables its selected files; omitting the key leaves them unsupported. Rust role classification follows Cargo target and source context rather than `testGlobs`. For example, in [the booking fixture](../../examples/sample-rust-repo/README.md):

```json
{
  "version": 2,
  "selectionMode": "globs-v1",
  "include": ["**/*.rs", "docs/**/*.md"],
  "exclude": ["**/target/**"],
  "docsDirs": ["docs"],
  "migrationsDirs": ["migrations"],
  "testGlobs": ["**/tests/**/*.rs"],
  "languages": { "rust": "on", "markdown": "on" },
  "semanticProvider": "none",
  "blockingRules": []
}
```

### Optional resolved navigation (`rust-analyzer` `2026-10-12` + Rust `1.98.1`)

Install the pinned toolchain and `rust-src` component:

```sh
rustup toolchain install 1.98.1 --component rust-src
```

Download the `rust-analyzer` `2026-10-12` standalone release asset for your host, verify its archive digest before extraction, extract it, and compute the SHA-256 of the **extracted binary** (which `rust.rustAnalyzerSha256` expects, without a `sha256:` prefix):

```sh
curl -fLsS --max-time 60 \
  https://github.com/rust-lang/rust-analyzer/releases/download/2026-10-12/rust-analyzer-aarch64-apple-darwin.gz \
  -o rust-analyzer.gz
echo "a2e45e828b37bfc4b507c2ca456e8b61096e0bdfbae225f3d33295546d1eeacf  rust-analyzer.gz" | shasum -a 256 -c -
gzip -dk rust-analyzer.gz
chmod +x rust-analyzer
shasum -a 256 rust-analyzer
./rust-analyzer --version
```

Pinned digests already recorded in [replay.md](../research/rust-indexing/replay.md) and [b06-curated-workspace-2026-10-18](../research/rust-indexing/results/b06-curated-workspace-2026-10-18/README.md):

| Asset | SHA-256 | Source |
| --- | --- | --- |
| `rust-analyzer-aarch64-apple-darwin.gz` (`2026-10-12`) | `a2e45e828b37bfc4b507c2ca456e8b61096e0bdfbae225f3d33295546d1eeacf` | `replay.md` |
| `rust-analyzer` binary (`aarch64-apple-darwin`, `2026-10-12`) | `c863e967a7244fa3687d7bd6235ac7abae5a7ce44bcbf8307eb1dc80aa85f397` | `b06-curated-workspace-2026-10-18` |
| `rust-analyzer-aarch64-unknown-linux-gnu.gz` (`2026-10-12`) | `d7219d5d8f5537bb227b521157aebddfe7e4a90f4a85a74f31e53722f5691025` | `replay.md` |
| `tree-sitter-rust.wasm` (`v0.24.2`) | `24c89bd9252255e4aebbcbd7d2d308bd92c86dd95a130fdc80efa49577b8d738` | `replay.md` |
| `web-tree-sitter-0.27.1.tgz` | `7346db659eb870a5284242851ab7aedea41d7397b8c7e95ff8d9ec5b5a80270f` | `replay.md` |

The extracted binary digest for Linux arm64 and both archive/binary digests for Linux x64 and Windows x64 are not recorded in the repository; verify and pin them locally after download. `rust-analyzer` initialization accepts version `0.3.3081-standalone` (`0.3.3081-standalone (2ad81e72b7 2026-10-11)`).

Add the optional `rust` block to `.semctx/config.json`:

```json
{
  "mode": "navigation",
  "trusted": true,
  "rustAnalyzerPath": "/absolute/path/to/rust-analyzer",
  "rustAnalyzerSha256": "c863e967a7244fa3687d7bd6235ac7abae5a7ce44bcbf8307eb1dc80aa85f397",
  "toolchainRoot": "/absolute/path/to/.rustup/toolchains/1.98.1-aarch64-apple-darwin",
  "target": "aarch64-apple-darwin",
  "features": [],
  "budgetMs": 30000
}
```

These are local trust values, not a sandbox. The analyzer digest, `rustc`, Cargo, `rust-src` and target library bytes are bound to the index. Navigation copies selected source and Cargo inputs into a temporary offline workspace with build scripts and proc macros disabled in LSP configuration. The toolchain's own source configuration is included in that identity; Cargo configuration in its physical ancestors is refused. Rust 2018, 2021 and 2024 are the bounded dialects; `cfg`, macro expansion, generated origins and indirect dispatch do not establish negative facts.

## Bounded Cargo manifest and workspace subset

Accepted inputs:

- `[package]` manifests with a valid `name`, SemVer `version` (direct or `{ workspace = true }`), and `edition` in `2018`, `2021`, or `2024` (direct or `{ workspace = true }`).
- Optional boolean `autolib`, `autobins`, `autotests`, `autoexamples`, and `autobenches`; optional `build` (`bool | string`).
- Conventional and explicit `lib`, `bin`, `test`, `example`, and `bench` targets contained within the package root, plus explicit external `mod` declarations without `#[path]` or `#[cfg]` attributes.
- `workspace.members`, `workspace.default-members`, `workspace.exclude`, and `workspace.package.{version,edition}` when unambiguous and confined inside the repository root.
- In navigation mode, local `path` dependencies confined inside the repository root and selected in the workspace snapshot.

Refused or unsupported inputs:

- Malformed `Cargo.toml` manifests or editions outside `2018`, `2021`, and `2024`.
- Absolute paths, Windows drive prefixes, backslashes, `..` escapes, or symlinks on Cargo manifests, metadata, `.cargo`, or dependency paths.
- Dual-role or ambiguous target paths (for example a file shared by source and test targets).
- Redirected `#[path = ...]` or conditional `#[cfg(...)]` external module declarations.
- Glob imports (`use foo::*;`) in navigation mode withdraw all LSP navigation relations for that request.
- Ambient `.cargo/config`, `.cargo/config.toml`, `rust-toolchain`, or `rust-toolchain.toml` files inside the workspace or toolchain ancestors.
- External (`git`, `registry`, `registry-index`) dependencies in navigation mode.

## CLI and MCP examples

From the fixture root:

```sh
semctx index --json
semctx index-health --json
semctx inspect symbol confirm --json
semctx semantic inspect invariant.rust-capacity --json
semctx semantic slice --symbol sym:function:domain/src/reservation.rs:confirm --format json
semctx control graph --json
semctx verify diff --format json
semctx impact diff --format json
```

MCP uses the existing `semctx-mcp` stdio server over newline-delimited JSON-RPC (`initialize` → `notifications/initialized` → `tools/call`):

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "method": "tools/call",
  "params": {
    "name": "semctx_inspect",
    "arguments": {
      "repositoryRoot": "/absolute/path/to/repo",
      "query": "confirm",
      "kind": "symbol"
    }
  }
}
```

The same transport serves `semctx_index_health`, `semctx_semantic_inspect`, `semctx_semantic_slice`, and `semctx_control_graph`. `index-health` reports outcomes, partial coverage, binding and freshness separately. `impact diff` carries no proof verdict and keeps `explicitlyUnaffected: []` (and `null` index-derived fields on broken binding) under [ADR 0030](../adr/0030-change-impact-contract.md). `qualified-static-v1` continues to refuse changed Rust with `OUTSIDE_BOUNDED_ESM_TYPESCRIPT_PROFILE`.

## Acceptance matrix

The status below describes this #347 parity candidate honestly. “Partial” means positive paths exist but the full cell or cross-OS CI proof is not closed yet. Source discovery and the #346 [engine matrix](../research/rust-indexing-discovery.md) inform the profile design; they are not proof of this implementation.

| Cell | Candidate evidence and test locations | Remaining boundary |
| --- | --- | --- |
| M01 selection/readiness | Partial: v1 preservation, v2 on/off/missing, excludes and Cargo-derived roles in `packages/ts-analyzer/test/discovery-selection.test.ts`, `rust/setup-selection`, and `packages/app-services/test/rust-indexing.test.ts`. | Full public readiness matrix and exact-head CI. |
| M02 crates/workspaces | Partial: multicrate fixture, Cargo membership, explicit target, single-crate detection, malformed `Cargo.toml` diagnostic, orphan and escape refusal in `packages/app-services/test/rust-indexing.test.ts` and `packages/workspace-analyzer-internal/test/workspace-analyzer.test.ts`. | Broader mixed-workspace manifest matrix across OSes. |
| M03 symbols/graph | Partial: retained declarations, `impl` inspection, private inline `mod` visibility suppression, stable grouping and collision refusal in `packages/app-services/test/rust-indexing.test.ts` and `packages/rust-analyzer/test/rust-extractor.test.ts`. | Full visibility and scope matrix. |
| M04 imports/references | Partial: cross-crate alias/reexport LSP joins and external `mod` file edges in `packages/rust-analyzer/test/navigation.integration.test.ts` and `packages/app-services/test/rust-indexing.test.ts`; glob imports are refused. | Broader unknown/ambiguous import matrix. |
| M05 calls/traversal | Partial: direct/transitive paths, function-value, trait-dispatch and conditional-call refusal in `packages/app-services/test/rust-indexing.test.ts` and `packages/rust-analyzer/test/navigation.integration.test.ts`. | Generic and macro uncertainty matrix. |
| M06 tests | Partial: inline, `#[test]`, conventional and explicit Cargo integration target roles, dual-role refusal and resolved recommendation in `packages/app-services/test/rust-indexing.test.ts`. | Full target-world coverage/refusal matrix. |
| M07 intentions/claims | Partial: explicit Rust markers join docs and expose contradictions/statement divergence; `pub` alone creates no `contract` claim in `packages/app-services/test/rust-indexing.test.ts` and `rust/typescript-index/src/claims.rs`. | Broader SQL/migration claim-authority matrix. |
| M08 evidence | Partial: source excerpts, marker ranges, CRLF identity and non-BMP LSP calls in `packages/app-services/test/rust-indexing.test.ts`, `packages/rust-analyzer/test/rust-extractor.test.ts` and `packages/rust-analyzer/test/navigation.integration.test.ts`. | Full cross-engine macro/generated-origin matrix. |
| M09 capabilities/authority | Partial: six independent ADR 0010 gate failures in `packages/app-services/test/rust-plane-a-gates.test.ts`, consumer-owned authority policy decoupling and `CAPABILITY_MISSING` refusal on unknown tuples in CLI/MCP (`rust/app/tests/rust_parity/m09_m21.rs`). | Integrated exact-head CI on Linux and Windows. |
| M10 SQLite/Git lifecycle | Partial: cold/stable/edit/add/delete/rename/checkout/worktree, toolchain/metadata capture (`Cargo.lock`, `rust-toolchain*`, `.cargo/config*`), and mid-analysis mutation preservation in `packages/app-services/test/rust-indexing.test.ts` and `rust/app/tests/rust_parity/m09_m21.rs`. | Cross-OS exact-head CI. |
| M11 index-health | Partial: analyzed/disabled/unsupported/failed outcomes, distinct edition vs membership reasons, partial coverage and freshness in `packages/app-services/test/rust-indexing.test.ts` and `rust/app/tests/rust_parity/m09_m21.rs`. | Additional external-failure paths and cross-OS CI. |
| M12 inspect | Partial: shared native CLI/MCP `inspect` decoding full ADR 0038 facts (`fromName`/`toName`, `relatedClaims`, `contradictions`, resolved `evidence`, `filesToRead`) with parity checks in `packages/mcp-server/test/rust-inspect.test.ts`, `scripts/rust-packaging.test.ts` and `rust/app/tests/rust_parity/m12_m15_m17.rs`. | Integrated exact-head CI and broader search-edge cases. |
| M13 verify diff | Partial: benign `WARN`, break/violation `BLOCK` (exit 3), advisory `WARN` and inadmissible refusal (including `index_rust_first.rs` exit code fix) in `packages/app-services/test/rust-indexing.test.ts`, `scripts/rust-packaging.test.ts` and `rust/app/tests/rust_parity/m09_m21.rs`. | Full exit-code matrix on Linux and Windows CI. |
| M14 impact diff | Partial: native ADR 0030 v2/Rust `impact diff` with `old`/`new` hunk attribution, `via`/distance chains, `surfaces`, `unresolved`, `explicitlyUnaffected: []` and null fields on broken binding in `packages/app-services/test/rust-indexing.test.ts`, `scripts/rust-packaging.test.ts` and `rust/app/tests/rust_parity/m14_m20.rs`. | Integrated exact-head CI. |
| M15 authored links | Partial: native CLI/MCP `semantic inspect` symbol resolution via `RepositoryLinkIndex` alongside `semantic check` and `change verify` in `packages/app-services/test/rust-indexing.test.ts`, `scripts/rust-packaging.test.ts` and `rust/app/tests/rust_parity/m12_m15_m17.rs`. | Integrated exact-head CI. |
| M16 control/proofs | Partial: coordinate graph, stale refusal, traversal/refinement/obligation witnesses and explicit non-SQL authorization diagnostics in `packages/mcp-server/test/rust-inspect.test.ts`, `packages/control-engine/test/rust-control.test.ts`, `scripts/rust-packaging.test.ts` and `rust/app/tests/rust_parity/m16_m18_m19.rs`. | Full proof mutation witnesses across OSes. |
| M17 semantic slice | Partial: CLI/MCP Rust-linked slice across `json`/`ascii`/`symbols`/`agent` formats and non-fabrication checks in `packages/mcp-server/test/rust-inspect.test.ts`, `scripts/rust-packaging.test.ts` and `rust/app/tests/rust_parity/m12_m15_m17.rs`. | Integrated exact-head CI. |
| M18 capsules/continuation | Partial: legacy handoff/resume anchor retention, Control Handoff v2 drift, and offline authorization capsule checks (`executionAuthority: "none"`) in `packages/mcp-server/test/rust-inspect.test.ts`, `packages/app-services/test/rust-reconciliation.test.ts`, `packages/change-authorization-verifier/test/rust-capsule.test.ts` and `rust/app/tests/rust_parity/m16_m18_m19.rs`. | Integrated exact-head CI. |
| M19 reconciliation | Partial: clean and dirty Rust post-image reconciliation, scope escape, drift and open unknowns in `packages/app-services/test/rust-reconciliation.test.ts` and `rust/app/tests/rust_parity/m16_m18_m19.rs`. | Integrated exact-head CI. |
| M20 provider/ContextPack | Partial: v2 Rust ContextPack selection without weakening `negativeEvidenceEligible: false`, distinct provider absence vs failure diagnostics and diagnostic-only unsealed candidates in `packages/app-services/test/rust-indexing.test.ts` and `rust/app/tests/rust_parity/m14_m20.rs`. | Integrated exact-head CI. |
| M21 qualification | Partial: TS/ESM extension gate refusing Rust in working-tree, staged and range checkouts with `OUTSIDE_BOUNDED_ESM_TYPESCRIPT_PROFILE` in `packages/app-services/test/qualified-checkout-boundaries.test.ts`, `packages/context-engine/test/analysis-admission.test.ts` and `rust/app/tests/rust_parity/m09_m21.rs`. | No Rust qualification expansion without a separate decision and proof; exact-head CI pending. |
| M22 interfaces/distribution | Partial: packaged `distribution-*` CLI, MCP and plugin parity smoke on `examples/sample-rust-repo` in `scripts/rust-packaging.test.ts` and `rust/app/tests/rust_parity/`. | No `macos-15` CI runner (held under [solo-maintainer authorization](../contributing/solo-maintainer.md)); CI covers `ubuntu-latest` and `windows-latest`, macOS arm64 is local only. |

## Remaining platform and budget boundaries

- **Platform coverage:** CI runs on `ubuntu-latest` and `windows-latest`. No new paid `macos-15` GitHub Actions runner is added (`HOLD` on new paid resources under [solo-maintainer authorization](../contributing/solo-maintainer.md)); macOS arm64 evidence is local only.
- **Corpus and budgets:** The pinned [pico-args corpus](../../packages/rust-analyzer/test/corpus/pico-args-0.5.0/PROVENANCE.md) is a small Rust 2018 snapshot. The [larger B06 candidate](../research/rust-indexing/results/b06-curated-workspace-2026-10-18/README.md) measures 10,672 analyzed Rust lines on macOS arm64 while retaining 20 unsupported files, one parser failure (`proc-macro2/src/fallback.rs`) and unapproved foreground budgets (250 ms / 60 s / 1 GiB). No Linux or Windows B06 performance measurements exist yet.
