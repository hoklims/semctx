# ADR 0039 — GitHub Releases as primary verified distribution channel

- Status: proposed (preparation tranche; switchover deferred until explicit cutover)
- Date: 2026-12-19
- Related: [ADR 0014](0014-plugin-delivery-is-observed-across-five-states.md), [ADR 0031](0031-change-scoped-ci-gates.md), [ADR 0037](0037-rust-gates-and-qualified-evidence.md), [Publishing Semctx](../publishing.md)

## Context

Semctx already compiles and packages its native runtime as three immutable platform archives published on GitHub Releases (`semctx-v<version>-linux-x64.tar.gz`, `semctx-v<version>-linux-arm64.tar.gz`, and `semctx-v<version>-win32-x64.zip`) accompanied by `checksums.sha256` and `release-manifest.json`. Each archive bundles the native `semctx` Rust binary alongside its required analysis companions (`bin/semctx-typescript-indexer[.exe]`, `bin/rust-parser/web-tree-sitter.wasm`, `bin/rust-parser/tree-sitter-rust.wasm`, and `bin/typescript-lib/*.d.ts`).

Today, however, the release pipeline and end-user installation path remain tightly coupled to npm:

1. `.github/workflows/release.yml` packs a universal npm launcher (`apps/cli`), publishes it to npm via OIDC, waits for `registry-ready`, and blocks promotion of the GitHub Release and `stable` branch on npm availability.
2. `.github/workflows/stable-delivery-proof.yml` and `scripts/test/governance-files.test.ts` pin npm package identity checks (`npm_sha`) as part of public release identity.
3. The CLI launcher cache (`scripts/build-cli-package.ts`) previously accepted a cached directory solely on the presence of `bin/semctx[.exe]`, without verifying companions, symlinks, version consistency, or per-file SHA-256 digests.
4. Both agent plugins (`plugins/claude-code/.mcp.json` and `plugins/semctx-control/.mcp.json`) still invoke `node` to run generated JS launchers (`dist/semctx-mcp.js` and `dist/semctx.js`) whose exact template digests are pinned by Rust verification (`rust/app/src/index_repository/verify/launchers.rs`) and `plugins/plugin-parity.test.ts`.

Relying on npm as the mandatory distribution authority adds registry propagation latency, an extra trusted-publisher failure domain, and a Node.js prerequisite for users who only want the native CLI.

## Decision

Adopt **GitHub Releases** as the primary, SHA-256-verified distribution authority for Semctx, with an incremental transition that decouples CI/release authority from npm before touching plugin launchers.

### 1. Primary channel: GitHub Releases with fail-closed bundle verification

- Each release tag `v<version>` publishes exactly five assets:
  - `semctx-v<version>-linux-x64.tar.gz`
  - `semctx-v<version>-linux-arm64.tar.gz`
  - `semctx-v<version>-win32-x64.zip`
  - `checksums.sha256`
  - `release-manifest.json`
- Every extracted native bundle is sealed by a local `.semctx-bundle-manifest.json` (`schemaVersion: 1`, `version`, `target`, `archiveAsset`, `archiveSha256`, `files`) covering all required files (`bin/semctx[.exe]`, `bin/semctx-typescript-indexer[.exe]`, `bin/rust-parser/web-tree-sitter.wasm`, `bin/rust-parser/tree-sitter-rust.wasm`, and every regular `.d.ts` file in `bin/typescript-lib/`), with zero symbolic links admitted.
- Direct installers (`scripts/install.sh` for Linux x64/arm64 and `scripts/install.ps1` for Windows x64) resolve only tagged releases (`vX.Y.Z` or `/releases/latest`, never `main`), verify archive SHA-256 against `checksums.sha256` fail-closed, verify the complete extracted bundle inventory, write `.semctx-bundle-manifest.json`, and swap into the install directory atomically.
- Release delivery proof independent of npm is provided by `scripts/prove-github-release-delivery.ts`, emitting a versioned `github_release_delivery_proof` receipt (`schemaVersion: 1`, `authority: "github-releases"`).

### 2. Progressive sunset of npm

- During the transition window, the universal npm package (`apps/cli`) continues to operate with the hardened cache verifier in `scripts/build-cli-package.ts` so existing `npx semctx` / `npm install` users retain fail-closed verification of companions and digests.
- At cutover, npm is demoted from mandatory release gate to deprecated/optional compatibility channel, and eventually retired once direct installers and plugin bootstrap no longer depend on npm registry availability.
- Existing published npm versions and historical GitHub Release archives remain untouched so already-installed packages never break.

### 3. Optional secondary channel: `crates.io` and `cargo-binstall`

- `rust/app/Cargo.toml` carries `repository = "https://github.com/hoklims/semctx"` and `[package.metadata.binstall]` target overrides mapping `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, and `x86_64-pc-windows-msvc` to the matching GitHub Release archive and `bin/{ bin }{ binary-ext }`.
- `rust/app/Cargo.toml` keeps `version = "0.1.0"` and `publish = false` until a dedicated crate-release decision aligns workspace crate versions and companion-bundle semantics (`cargo-binstall` extracts `bin/semctx[.exe]` directly and does not by itself provision `bin/semctx-typescript-indexer`, `bin/typescript-lib/`, or `bin/rust-parser/*.wasm`, so `cargo-binstall` remains an optional secondary channel rather than a replacement for the full bundle installers).

### 4. Separation of concerns: CI/release decoupling vs. removing Node from plugins

This transition explicitly separates **two independent phases**:

- **Phase A — Decoupling CI and CLI distribution from npm**:
  - Harden the launcher cache (`scripts/build-cli-package.ts`), ship `scripts/prove-github-release-delivery.ts`, ship direct installers (`scripts/install.sh` and `scripts/install.ps1`), and declare `cargo-binstall` metadata.
  - At Phase A switchover, update release workflows and release-identity checks so GitHub Releases (`github_release_delivery_proof` + `checksums.sha256` + `release-manifest.json`) becomes the authoritative release gate without requiring npm publication.
- **Phase B — Removing the Node.js requirement from `.mcp.json` plugin launchers**:
  - Both `plugins/claude-code/.mcp.json` and `plugins/semctx-control/.mcp.json` currently launch `node` on `dist/semctx-mcp.js`.
  - Replacing those JS launchers with native/direct bootstrap requires host-level verification across Claude Code and Codex (cross-platform command resolution, MCP stdio framing, plugin cache layout, and updating the Rust launcher verifier). Phase B is intentionally decoupled from Phase A so npm removal is not blocked by host MCP launcher changes, and plugin parity is never weakened mid-flight.

## Governed contracts to update at switchover

The preparation tranche leaves all currently governed release and plugin contracts untouched. At the explicit switchover commit(s), the following pinned contracts must be updated together and re-verified:

### Phase A switchover (CI / release / documentation contracts)

1. `.github/workflows/release.yml` — remove mandatory `pack-npm` / `publish` / `registry-ready` gating from `promote`, wire `scripts/prove-github-release-delivery.ts` as the release proof gate, and verify direct installers (`scripts/install.sh`, `scripts/install.ps1`) in platform smoke jobs.
2. `.github/workflows/stable-delivery-proof.yml` — replace `npm_sha` public identity assertions with GitHub Release tag/asset/checksum identity verification.
3. `scripts/test/governance-files.test.ts` — update `publicIdentityProblems`, `releaseVerificationProblems`, and workflow job/step assertions to pin the GitHub Releases workflow contract instead of `pack-npm` / `npm_sha`.
4. `scripts/documentation-integrity.ts` and `scripts/test/documentation-integrity.test.ts` — update release brief and landing-page checks that currently require npm URLs (`https://www.npmjs.com/package/semctx/v/<version>`) and `npx semctx@<version>` snippets.
5. `docs/publishing.md`, `README.md`, `site/landing/index.html`, and `docs/releases/v<version>.md` — document GitHub Releases direct install commands as primary and mark npm as deprecated/retired.

### Phase B switchover (plugin runtime & launcher contracts)

6. `scripts/build-plugin-runtime.ts` — update generated plugin runtime artifacts and remove Node-only bootstrap assumptions once native host bootstrap is proven.
7. `plugins/claude-code/.mcp.json` and `plugins/semctx-control/.mcp.json` (plus their generated `plugins/*/dist/*` entrypoints) — migrate MCP command invocation off `node`.
8. `plugins/plugin-parity.test.ts` — update parity assertions for the new plugin runtime/launcher shape.
9. `rust/app/src/index_repository/verify/launchers.rs` — update pinned `GENERATOR_SHA`, `CLI_SHA`, and `MCP_SHA` constants (or replace the template verifier) to match the new plugin launcher contract.
10. `packages/app-services/src/analyzer-identity-generated.ts` — regenerate via `bun scripts/analyzer-identity.ts` whenever `scripts/build-cli-package.ts` or `scripts/build-plugin-runtime.ts` changes.

## Consequences

- **Positive**: Users can install verified native Semctx bundles directly from GitHub Releases with zero npm dependency; cache hits are cryptographically checked against the full bundle inventory and reject symlinks and partial extractions fail-closed; release delivery can be proven offline and independently of npm.
- **Negative / Trade-offs**: During the transition window, both the npm launcher and direct installers coexist and share the `.semctx-bundle-manifest.json` schema; `cargo-binstall` cannot independently provide the TypeScript/WASM companions without additional companion provisioning.
- **Reversibility**: Until Phase A switchover modifies `.github/workflows/release.yml`, the preparation artifacts are strictly additive (except the fail-closed cache hardening in `scripts/build-cli-package.ts`) and can be rolled back without impacting published releases or plugin hosts.
