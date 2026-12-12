# Changelog

All notable changes to `semctx` are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project aims to follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html). `0.1.0` is the first tagged release.
Since `0.1.11`, the npm CLI, both marketplace plugins, the release-managed `stable` branch and the
GitHub Release advance together through the tag-driven lockstep workflow documented in
[`docs/publishing.md`](docs/publishing.md).

## [Unreleased]

## [0.5.3] - 2026-12-12

### Fixed

- Pin the Action’s optional report uploader to the verified commit. Test report upload on the preparation branch. The [0.5.2 release](docs/releases/v0.5.2.md) remains a prerelease.
- The release branch verifies all six groups before tagging, including the Rust tests that require the compiled process supervisor. The [0.5.1 run](docs/releases/v0.5.1.md) stopped before packaging.
- The release workers install ripgrep for the source fallback tests. Four Bun
  groups and two Rust groups now verify the tagged source in parallel. Every
  platform build checks all six results before compiling.
- The [0.5.0 tag](docs/releases/v0.5.0.md) stopped before publication. Upgrade
  from 0.4.5 using the [0.5.3 release notes](docs/releases/v0.5.3.md).

### Changed

- The npm CLI and the Codex and Claude Code plugins launch the Rust executable. The
  first launch downloads a verified platform archive and caches it for the same version.
  The archive still contains the analysis companion. See the [release notes](docs/releases/v0.5.3.md)
  for supported systems and commands that remain unavailable.
- The GitHub Action uses the release tag matching the generated workflow. A missing
  or damaged release bundle stops verification on that tag.
- Development and CI use Bun 1.4.3. Users need Node 22.12.0 or newer for the launchers.
- Tooling scripts record a process signal as a string when Bun 1.4.3 reports an unnamed signal
  by its number; named signals are recorded exactly as before.

### Fixed

- A version 1 configuration now resolves imports through the `paths` and `baseUrl` of the nearest
  `tsconfig.json` (`extends` included) in a TypeScript-only graph, as version 2 does since #354.
  A test that imports by alias (`@/lib/guard`) previously produced no `imports`, `tested_by` or
  `covers` edge, so `change verify` blocked an invariant-constrained symbol as changed without a
  covering test although a test imports it. The version 1 analysis input identity binds the
  configuration files read, so editing `paths`, `baseUrl` or an inherited configuration makes the
  index stale; it binds them only while a selected file is governed by `paths` or `baseUrl`, so a
  version 1 repository without either keeps its extraction and identity unchanged. A repository that
  declares them is stale once after upgrading and gains the alias edges on the next index.
- In a version 2 configuration, an import resolved by the `paths` or `baseUrl` of the nearest
  `tsconfig.json` (`extends` included) now produces its `imports` edge, its cross-file `calls`
  edges and its test link in a TypeScript-only graph, as the same import written relatively
  does (#354). Previously a repository importing only by alias indexed with no `imports` edge, so
  `impact diff` and `verify diff` returned empty sets that read as "no dependents". Only `paths`
  and `baseUrl` are taken from the configuration, and only for imports written in a selected
  file. The mapping only adds a repository module: any other specifier, including a package
  hoisted above the analyzed root and the `require` form of a dual package, resolves as before,
  and a configuration without either field leaves the extraction byte-identical. A mapped target
  outside the repository is not read, and a repository file reached through an alias is refused
  with `IMPORT_OUTSIDE_REPOSITORY` or `REFERENCE_OUTSIDE_REPOSITORY` when it imports or references
  outside the repository, as the relative spelling of the same chain is. The confinement walk
  now classifies a specifier as TypeScript does, so an absolute import of a file outside the
  repository is refused with `IMPORT_OUTSIDE_REPOSITORY` where it was read silently before.
  Version 1 configurations, JavaScript-enabled graphs and retained compiler snapshots are
  unchanged for the mapping itself. A
  specifier that stays unresolved is still not reported as such: an empty result is not evidence
  of no dependents. `package.json` `imports`/`exports` entries that point to build output stay
  unresolved in a checkout that is not built.
- A live freshness observation inspects each governing TypeScript configuration once per pass
  instead of once per source it governs (#355). On a pnpm workspace whose packages extend a shared
  member configuration, one `index-health --section` page took about 40 s for 2 300 selected files
  in a synthetic Windows 11 reproduction and now takes about 8 s; the gain depends on the
  workspace shape and was not measured on Linux or macOS. Report content and cursors are unchanged
  for the same inputs. Every page still observes the working tree live, so reading a whole section
  by cursor costs one observation per page; `semctx index-health --json` returns every detail in
  one call.

## [0.4.5] - 2026-10-13

### Fixed

- Release-source verification has a 60-minute budget instead of 30 minutes. The immutable
  v0.4.4 tag exhausted its verification budget before publication; npm publication, two-host
  delivery and stable promotion did not run. Other release gates, ordering and OIDC permissions
  are unchanged.
- This corrective release carries the workspace scope, shared TypeScript configuration,
  freshness and Windows cleanup fixes from PRs #339, #340 and #341, together with the opt-in
  authorization reuse policy from PR #344. Exact timestamp ordering preserves assertion and
  provider validity bounds across production and independent replay. Caller-owned storage and
  atomic consumption remain the caller's responsibility. PRs #349 and #350 are outside this release.

## [0.4.4] - 2026-10-13

### Fixed

- Workspace discovery honors configured exclusions. A manifest copy under an excluded directory
  no longer claims a workspace identity and blocks every evaluation with `AMBIGUOUS_LAYOUT`.
- Bare v2 directory-name globs preserve selected descendants; workspace discovery and file
  discovery agree on exact-file and recursive-subtree exclusions.
- A TypeScript configuration extending a workspace member's shared configuration
  (`"extends": "@scope/config/tsconfig/base.json"`) resolves when that member is not installed,
  through the link a `workspace:` dependency would create. Previously every source governed by
  such a configuration failed with `SOURCE_CONFIGURATION_INVALID:6053`. Installed paths keep
  precedence and retained compiler snapshots are unchanged.
- Synthetic workspace configuration links reject file and ancestor symlink escapes, including
  relative inherited paths, and accept whitespace in valid semver comparators.
- Ordinary v2 TypeScript and JavaScript freshness bind the workspace manifests and inherited configuration
  consumed by that resolution, including failed links, while preserving LF/CRLF equivalence.
- `index --record` no longer reports a blob committed with CRLF bytes as hidden when
  `core.autocrlf=true` leaves those bytes unconverted in the working tree.
- Discovery skips an unreadable directory whose whole subtree is excluded, such as a package
  store owned by another user, instead of failing with `IO_ERROR`. Recursive exclusions also cover
  nested unreadable paths and workspace links. Other unreadable directories
  still fail closed.
- On Windows, the installer's deferred Codex cleanup no longer flashes a console window every
  five seconds while it polls `codex plugin list` for up to twelve hours.

## [0.4.3] - 2026-10-12

### Added

- Observed setup scope and bounded include proposals, without automatic configuration changes.
- Opt-in qualified JavaScript ESM analysis with retained-input, analyzed-scope and Git identity
  requirements; unsupported implicit execution remains an explicit refusal.

### Fixed

- Committed-range verification recovers guards removed, moved or stripped from its base tree.
  Base blobs are read without checkout filters; unsafe paths and incomplete selected base
  analysis refuse. Previously passing guard removals can now report WARN or BLOCK.
- SQLite writer contention is bounded and CLI commands reliably release repository stores.
- Multicore CI reports are archived separately for each OS, shard and workflow attempt.
- Pre-commit examples keep indexing outside the hook and launch Bun from a trusted installation.
- MCP SDK, lint tools and GitHub Actions receive maintenance updates with regenerated bundles.

## [0.4.2] - 2026-10-06

### Fixed

- Codex installation accepts valid inactive execution profiles. Selected profiles, authority or
  discovery settings, malformed values and unsupported reasoning-summary or verbosity values
  still refuse before installation.
- Plugin metadata follows native Codex cache selection, including a direct local override and
  the selected version. Residual unselected versions no longer block a valid installation;
  missing or incoherent selected payloads still refuse.
- The reserved `latest` alias must be stable and point directly to the selected confined cache.
  Raw traversal segments and other unsupported links refuse before following their targets.
- Windows installation and deferred cleanup resolve verified Codex `.cmd`/`.bat` launchers to
  Node and the adjacent JavaScript entrypoint while preserving arguments and safety deadlines.

Publication, installation and active-session loading retain their separate evidence. This patch
does not change semantic coverage, freshness requirements, execution permissions or proof gates.

## [0.4.1] - 2026-10-02

### Fixed

- MCP stdio accepts inline diffs above the SDK's former 10 MiB default within an explicit
  32 MiB wire-message limit. Oversized messages close the transport with a payload-free stderr
  diagnostic directing callers to omit `gitDiff` and read the diff from Git.
- The dual-era MCP factory and ordinary Git-backed verification remain unchanged. Providing a
  diff still does not establish its Git source identity or prove runtime/business correctness.

## [0.4.0] - 2026-10-02

### Changed

- **BREAKING NOTE:** malformed, unreadable, unsafe, stale or unsealed inputs that earlier versions
  could accept or downgrade to success are now rejected explicitly. Valid historical capsules keep
  their original formats, and the index-binding recovery admissibility contract is unchanged.
- Workspace and semantic corruption, unusable GitHub Action verdicts, invalid blocking-hook stdin
  and control queries without matching freshness seals now produce visible refusal outcomes.
- Analyzer I/O failures and source-confinement failures remain failed producer outcomes. Admitted
  TypeScript inputs retain libraries, resolution, types, symbols, JSDoc and cross-file calls.
- The optional CocoIndex adapter uses the supported `ccc version` and bounded
  `search --json --limit N -- QUERY` forms. Timeouts, process failures and invalid output stay
  distinct from a valid empty result; an absent provider remains optional.

### Fixed

- Reconciliation validates committed artifacts through the existing schema and hash contracts.
  Git capture distinguishes an unborn repository from a failed HEAD observation.
- Guard and Action annotations no longer let malformed transport data become an advisory success
  or an unsafe workflow-command property.

## [0.3.9] - 2026-10-02

### Fixed

- Ordinary CLI errors use their actual name and message instead of a stale Bun stack header.
  `SEMCTX_DEBUG=1` retains useful stack frames; SemctxError handling and exit codes are preserved.
- Plane-A index health groups canonical scopes instead of repeatedly digesting each pair,
  retaining producer checks, cardinality and output order.

### Changed

- MCP server SDK 2.2.0 interoperates with the retained client/core 2.0 baseline. Generated
  CLI/MCP bundles include the update; Zod 3 and the SDK Zod 4 alias remain unchanged.
- ESLint, typescript-eslint, Ruff, zizmor and Bun development types receive their maintenance
  updates. Runtime/build Bun 1.4.0 and TypeScript 5.9.3 remain the tested baseline.

### Verification

- Two real processes exercise atomic writes, with safe Windows refusals explicitly bounded.
- Worker benchmark equivalence now refuses a sample that took the wrong execution path.
  The canonical test scheduler and change-scoped CI policy remain unchanged.

## [0.3.8] - 2026-10-01

### Changed

- TypeScript extraction uses the compiler's semantic JSDoc parsing mode. It avoids allocating
  prose JSDoc trees in loaded dependencies while retaining types, libraries, resolution, raw
  comments and Semctx markers. Matched local mono-worker probes observed 6–14% lower peak RSS
  with byte-identical structured facts; this is not a Lobby crash reproduction or a statistical
  performance estimate. Explicit workers still duplicate their semantic contexts.

### Fixed

- The compatibility regression fixture removes every Bun provisioning occurrence, preserving
  its missing-provisioning scenario after CI moved to a multi-job matrix.

## [0.3.7] - 2026-09-28

### Fixed

- Codex preflight and plugin diagnostics read layered TOML and physical plugin metadata without
  starting Codex. Native version and inventory commands create profile bookkeeping even when used
  only for inspection; they are no longer invoked during dry-run or default plugin status.
- Every effective marketplace is validated using the supported manifest priority. Malformed or
  linked configuration, unsafe local sources, raw metadata drift and directory identity changes
  fail closed before installation. A local source cannot impersonate the official Git marketplace.
- Active cache directory and declared version remain distinct. A local development override is
  reported as a conflict for stable installation and retains its actual path in diagnostics.

### Changed

- Host detection uses a read-only PATH lookup. Install JSON reports `version: null` for an
  executable whose version has not been observed, rather than launching it to infer the version.

## [0.3.6] - 2026-09-27

### Fixed

- Claude Code diagnostics and install planning read declarative metadata without launching its CLI,
  so `plugin-status` and dry runs do not create first-use profile bookkeeping.
- Multi-host installation completes fresh read-only validation for every requested host before the
  first marketplace or plugin mutation, while retaining the per-host validation at apply time.
- Host-reported filesystem identities remain raw until confinement and type checks complete. Linked
  parents, unsafe traversal, ambiguous separators, whitespace-bearing cache paths and malformed
  version segments fail closed instead of selecting a different file or directory.
- Attestation scratch placement excludes both lexical and canonical project and host homes, including
  local aliases that strict inventory reads correctly refuse.

### Changed

- Codex and Claude delivery status keeps installed, configured, loaded, approved and observed state
  separate. Missing runtime evidence remains `UNKNOWN` and no trust or session activation is inferred.

## [0.3.5] - 2026-09-26

### Fixed

- The `index-control-plane` skill rereads the Semctx verdict after a recovered index is recorded,
  so a negative cached route does not hide recovery (HOK-834). Host version skew stays visible.
- The HOK-834 regression gate rejects skipped and expected-failure tests. Plugin inventory checks
  reject hidden symbolic links, and the CLI retains error messages when Bun omits them from stacks.
- Immutable-tag delivery proof recognizes a Codex marketplace checkout only when its expected tag
  resolves to the observed commit, including detached checkouts without legacy metadata.

### Added

- Both marketplace plugins ship the corrected index-control runtime skill and scripts. The shared
  source contains its regression suite; native host routing hooks remain separately configured.

## [0.3.4] - 2026-09-25

### Fixed

- `semctx setup --dry-run --json` is now strictly read-only: it validates deterministic workspace
  conflicts and reports planned config, semantic and `.gitignore` changes without writing files or
  building an index. Index and readiness outcomes remain explicitly unknown until real setup runs.
- `semctx install` runs that workspace preflight before any Codex or Claude marketplace mutation,
  so a malformed config, unsafe link or scaffold conflict cannot leave host installation partially
  applied first.

## [0.3.3] - 2026-09-24

### Added

- `semctx impact diff` emits `ChangeImpact` v1: what a change can affect (`directlyAffected`,
  `transitivelyAffected`, `possiblyAffected`, each with its reason and link chain), the claims and
  declared surfaces it exposes, the known blast radius, and every boundary where the modeled reach
  stops. It decides no proof, test or gate, and never states non-impact (ADR 0030).

## [0.3.1] - 2026-09-16

### Added

- `semctx verify hook pre-commit|pre-push` carries the guarded content proof as the last job of a
  project-managed Git hook chain (Lefthook, husky). Pre-commit compares the post-writer tree with the
  recorded baseline and re-records only on drift; pre-push checks the tree of every pushed commit and
  never records. Opt in with `"hooks": "project-managed"` in `.semctx/guard.json` (ADR 0029,
  issue #169).

### Changed

- Guarded mode rejects hook bypass on both terminal verbs: `git commit --no-verify` / `-n` and
  `git push --no-verify` are non-authorizing (push previously listed `--no-verify` as safe; commit
  did not inspect it). Under the project-managed declaration the sample-only hooks-directory rule no
  longer applies; without it, ADR 0007 is unchanged.

## [0.3.0] - 2026-09-13

### Added

- Explicit `semctx index --record` recovery rebuilds the current index and records a new
  verification without treating an obsolete baseline as authority or erasing failed-rebuild evidence.
- `semctx control handoff explain` and its MCP counterpart produce source-backed continuation
  reports from immutable Handoff v2 capsules, with applicability, remaining work and limitations.
  A packaged continuity walkthrough exercises capture, drift and refused resumption.
- Opt-in `semctx migrate config` compares legacy v1 discovery with an explicit v2 proposal.
  Applying binds to the reviewed plan, preserves exact backups and supports explicit restoration;
  authored declarations, index data and verification baselines remain untouched.
- Index lifecycle tests cover edits, branches, concurrent linked worktrees, a persistent MCP
  consumer and abrupt process termination before and after SQLite commit.
- Repeated indexing benchmarks capture native CPU and peak RSS with full semantic fingerprints
  on synthetic Windows, Linux and macOS corpora.

### Changed

- Repository-state hashing avoids per-file Git subprocesses when no Git content conversion applies,
  preserving the Git fallback, before/after observations and exact source-binding semantics.

### Limits

- Mac/lobby performance, full indexing budgets and human outcomes remain NOT_MEASURED.
  No incremental indexing, provider replacement, daemon or new execution authority is claimed.
  Configuration migration is explicit; installation alone does not migrate a repository.

## [0.2.1] - 2026-09-12

### Security

- Plugin MCP servers pin Bun's working directory to the installed plugin: Claude Code launches
  `bun --cwd ${CLAUDE_PLUGIN_ROOT}` and Oh My Pi `bun --cwd ${PLUGIN_ROOT}` before the bundle
  path. A host that started the server inside the analysed checkout previously let that checkout's
  `bunfig.toml` `preload` scripts run, and its `.env` load, before the server existed. Codex already
  resolves its launch against the installed plugin. (Quality audit 2026-09-09, SEC-PPLUG-01.)
- The GitHub Action runs every `bun` step from the action's own checkout and passes the analysed
  repository as an absolute `--root`. The verify step previously ran Bun inside the pull-request
  checkout, so a pull request's `bunfig.toml` could execute code on the runner before semctx
  started. `working-directory`, `config-path` and `report-path` keep their documented meaning.
  (SEC-PPLUG-02.)
- Nothing semctx opens under `.semctx` may be a symlink or junction, dangling ones included: the
  directory itself, `config.json`, `semctx.db` with its SQLite `-wal`/`-shm`/`-journal` sidecars,
  `context-packs`, `verification-state.json`, the `semantic`, `changes` and `targets` directories
  (down to each target directory), the `working` directory with its pointer and handoff files,
  the anchor-migration transaction directory and the feedback store with its writer lock are
  checked before every read, write, scaffold, `init` and `init --preset` — including
  the read-only index reader behind readiness and `semantic check`, the reconciliation loader
  and the anchor migration. The refusal code depends on the surface: `CONFIG_INVALID` for the
  workspace, the semantic store and the migration entry, `CONTROL_INPUTS_UNSAFE` for the
  reconciliation loader and target artifacts, `STORE_ERROR` for the feedback store and a
  migration transaction. Every file written under `.semctx` (and `.gitignore`, which `init`
  maintains) goes through a writer that refuses a link at the destination or at any ancestor
  below the root and stages through an unguessable temporary name checked with `lstat` and
  created exclusively, so a planted `<file>.tmp` link is never followed; the writers with their
  own protocol (feedback store, anchor migration, target artifacts, control handoff) check every
  name a checkout can ship the same way. The `verify --output` report, which the GitHub Action
  writes inside the analysed checkout, is staged through an unguessable temporary name as well
  instead of a fixed `<report>.tmp` a pull request could ship as a link. Reads and rewrites could
  previously land outside the repository through a planted link. (SEC-PB-01.)

### Compatibility

- Quality tooling moves to ruff 0.16.6 and zizmor 1.30.0; `requirements-quality.txt` and the
  `ruff.toml` `required-version` stay aligned, as the governance test requires. The ESLint
  development dependencies move to typescript-eslint 8.70.0 and globals 17.12.0. No runtime
  dependency changes.

## [0.2.0] - 2026-09-10

### Added

- A packaged three-case walkthrough, frozen public-change replay and public evidence page.
  The walkthrough shows structural impact, an exported-contract warning and an explicit runtime
  correctness limit. Replay labels remain UNKNOWN; efficacy scores and human metrics are unmeasured.
- Voluntary local feedback tied to exact report/finding/source identities, plus allowlisted support
  reports. Exports require an explicit command and never upload data.
- Contributor setup inspection, named test scopes and a temporary failing-then-passing regression.
  Full verification continues to invoke the existing canonical repository gate.
- Experimental Oh My Pi support through the existing tag-pinned catalogue, Agent-Plugins manifests,
  an embedded CLI shim and the shared opt-in Git guard. No mirror or OMP/Bun fork is required.

### Fixed

- Deleted files remain in change reports, including whole-file changes without surviving symbols.
- Report identities preserve prototype-named additive JSON fields. Pilot and public projections
  reject incomplete or contradictory evidence rather than presenting a successful observation.

### Compatibility

- CLI and plugins require Bun >=1.4.0. Existing verification/MCP contracts and default advisory
  guard behavior remain in force. Feedback/support use separate v1 formats; verify-report v1
  accepts additive fields. OMP remains outside stable host-delivery attestation.
- Participant studies and the fourteen-day follow-up were waived for this release. No adoption,
  retention, comprehension, contribution-time or accuracy result is claimed.

## [0.1.20] - 2026-09-05

### Fixed

- `doctor` checks source binding, freshness and coverage before reporting a healthy index.
  Partial usable coverage is visibly degraded; stale, missing or corrupt evidence is blocked.
  Diagnostics use an immutable database reader and preserve configuration and authored files.
- npm acceptance and public availability are separate release steps. The read-only availability
  job tolerates asynchronous scanning for up to 30 minutes; wrong commit identity and registry
  access failures still block promotion. Retrying failed jobs does not republish an accepted package.
- Installation documentation and delivery host pins are checked against machine-owned versions.
  The packaged README now requires Bun 1.4.0, matching the package. Other host versions remain
  unproven; the tested baseline does not claim the earliest historical plugin support.

### Compatibility

- Doctor retains its existing JSON fields and exit codes (0 healthy, 1 otherwise). The index check
  adds `status` (`healthy`, `degraded`, `blocked`); callers must no longer expect a stale index to
  report healthy merely because its database exists. CLI compatibility advice remains non-blocking.
- No repository data migration, automatic index rebuild or baseline reseal is performed.

## [0.1.19] - 2026-09-04

### Fixed

- **Keep nested Git worktrees out of the parent index**
  ([#136](https://github.com/hoklims/semctx/pull/136)): source and workspace discovery skip
  nested worktree markers while still accepting a worktree as the requested repository root.
  An unreadable Git marker fails discovery instead of silently omitting source files.

- **Replay and complete stable delivery proofs**
  ([#130](https://github.com/hoklims/semctx/pull/130),
  [#131](https://github.com/hoklims/semctx/pull/131),
  [#132](https://github.com/hoklims/semctx/pull/132)): published releases can be rechecked,
  isolated Codex homes exist before installation, and Git-backed marketplace identity is
  accepted without weakening commit or bundle verification.

- **Keep quality-tool versions consistent**
  ([#133](https://github.com/hoklims/semctx/pull/133),
  [#135](https://github.com/hoklims/semctx/pull/135)): Ruff's configuration and requirement
  share version 0.16.5; ESLint 10.9.1, typescript-eslint 8.68.0, and Bun 1.4 types are
  validated together with the existing Bun 1.4.0 runtime.

- **Distinguish an unsupported host plugin CLI from an absent host or a generic query error**
  (HOK-585): `semctx plugin-status` and `semctx install` recognize a closed set of host-CLI
  command-parser rejections (for example `error: unexpected argument 'marketplace' found`) and
  report `HOST_INTERFACE_UNSUPPORTED` — distinct from `HOST_NOT_DETECTED` and from an ordinary
  `HOST_QUERY_FAILED`/timeout/malformed-output failure, which keep their existing precedence and
  reasons. No convergence or install command is ever emitted for an unsupported interface.
  `plugin_delivery_status` advances to `schemaVersion: 2`: `marketplace.configured` is now
  `boolean | null` — `false` only for a proven, successfully read, empty inventory, `null` whenever
  the inventory itself could not be read. `installed.enabled` is audited the same way: a host that
  reports no boolean for it is `null`, never an optimistic `false`. `semctx install --dry-run` no
  longer recommends re-running without `--dry-run` when its own read-only inventory probe already
  failed or conflicted; the recovery step names the specific host CLI upgrade instead.

- **Reindex a repository whose baseline predates this build**
  ([#134](https://github.com/hoklims/semctx/pull/134)): a `.semctx/verification-state.json` written
  by an earlier schema is now reported as `EVIDENCE_BASELINE_SUPERSEDED`, a warning, instead of
  `EVIDENCE_BASELINE_INVALID`, an error. The distinction matters because `index` refuses to seal on
  any lifecycle error: a superseded baseline gated the one operation that produces a current one,
  while `verify diff` answered `BLOCK` and advised re-running `index`. The only exit was to delete
  the file, which no message named. `semctx doctor` reported `OK workspace healthy` throughout.

  A superseded baseline is still never evidence: it is replaced, never reinterpreted, and the
  guarded hook already refuses every pre-v3 shape as `legacy`. Only a version this build
  recognises with its complete historical shape is superseded — an unknown version, an absent one,
  or malformed fields in any recognised version stay `EVIDENCE_BASELINE_INVALID`, so recognition does not extend
  trust to whatever names itself one. The warning carries the remedy, and the model stays
  consistent, so a repository that has crossed the v2 to v3 migration reindexes and reseals without
  manual file surgery.

## [0.1.18] - 2026-09-01

### Added

- **Explain and replay change decisions**
  ([#125](https://github.com/hoklims/semctx/pull/125),
  [#126](https://github.com/hoklims/semctx/pull/126)): Semctx can seal the intent, source state,
  diff, evidence, unknowns, policy, and `ALLOW`, `DENY`, or `REQUIRE_EVIDENCE` verdict in a closed,
  content-addressed `ChangeAuthorizationCapsuleV1`. `semctx control verify-authorization` and the
  read-only `semctx_control_verify_authorization` MCP tool replay that decision outside the host and
  process that produced it. The caller pins the expected authority; a capsule never grants write,
  commit, push, merge, or deployment authority.

- **Prove fresh delivery on Codex and Claude Code**
  ([#98](https://github.com/hoklims/semctx/pull/98)): after npm publication and `stable` promotion,
  the release workflow installs both plugins through fresh, isolated host homes. It binds the
  marketplace commit, manifests, and executed CLI/MCP bundle digests to the tagged release, runs
  real `doctor` and MCP smokes, and archives one JSON proof for 90 days. The proof establishes
  delivery to the next session; it does not claim that an already running session reloaded.

- **Oh My Pi marketplace catalog**
  ([#112](https://github.com/hoklims/semctx/pull/112)): OMP users can install the same Claude plugin
  tree from the repository's `stable` channel, with manifest and runtime parity checked alongside
  Codex and Claude Code.

- **Stable symbol identities and anchor diagnostics**
  ([#118](https://github.com/hoklims/semctx/pull/118)): Semctx separates semantic identity from a
  declaration's current line and reports when an anchor migrated, degraded, or became ambiguous.
  Reindexing no longer silently turns a moved symbol into a different symbol.

- **Bounded multicore TypeScript indexing**
  ([#115](https://github.com/hoklims/semctx/pull/115),
  [#117](https://github.com/hoklims/semctx/pull/117)): large repositories can release discovery
  memory before rescans and analyze isolated file shards with Bun workers, while deterministic
  ordering and the single-process fallback preserve the same graph.

- **Shadow lifecycle hook for `before_completion`**
  ([#28](https://github.com/hoklims/semctx/issues/28)): both plugins now ship
  `hooks/semctx-lifecycle.mjs`, a Node ESM observer that automates exactly one checkpoint of
  `AgentLifecyclePolicyV1`. A `PostToolUse` entry matched on the bundled `semctx` MCP namespace records the canonical
  `AgentWorkflowStageIdV1` of each Semctx MCP tool that ran, into a session-local git-ignored
  ledger under `.semctx/working/agent-lifecycle/`, and a `Stop` entry evaluates
  `before_completion` at end of turn and writes the advisory to stderr, only when the observed
  set has changed since the last advisory — a host ends a turn many times per session, so a
  completed cycle must not keep reporting a stale green over turns that produced no evidence.
  The same observed
  sequence produces the same report and the same `reportHash` on Codex and Claude Code, and the
  report is byte-identical to `evaluateAgentLifecycleCheckpointV1` for every checkpoint input a
  matrix test exercises.

  It never blocks: every path exits with success, nothing is written to stdout, and no output
  carries a host decision field. It reads four envelope fields (`hook_event_name`, `session_id`,
  `cwd`, `tool_name`) and never a prompt, transcript, tool payload or source file; the ledger
  holds stage enums only and its file name is a SHA-256 digest, so the host session id never
  reaches the disk. It binds to `cwd` itself and never to an ancestor, so a scratch directory
  inside a Semctx repository stays a no-op instead of writing that repository's ledger. It never
  starts the Semctx runtime, so it never asserts `semctx_ready`. It stays silent when it observed
  nothing, so a host that does not deliver tool events is never reported as an agent that skipped
  its completion stages. `SEMCTX_LIFECYCLE=off` disables it.

  `hooks/semctx-lifecycle-contract.json` is generated by `plugin:build` from
  `AGENT_WORKFLOW_CONTRACT_V1` and `AGENT_LIFECYCLE_POLICY_V1`, so the out-of-process evaluator
  cannot restate a policy that has moved; `plugin:check` fails on drift and on any divergence
  between the two host copies.

  Scope is deliberately one checkpoint. `before_implementation_write` needs the task altitude,
  `after_repository_edits` needs observed touched coordinates and `before_compaction` needs the
  Handoff v2 payload — none of which a host hook envelope carries — so those three stay manual
  with no automatic host hook. Enforcement stays `shadow`, and the ledger is operational state,
  not product telemetry: nothing is measured, aggregated or retained across repositories. The
  measured shadow-mode milestone in [`ROADMAP.md`](ROADMAP.md) is therefore not reached, and #28
  stays open.

- **Bun 1.4 and native macOS verification**: the runtime, plugin generator, release workflow and
  composite GitHub Action now share the Bun 1.4.0 baseline. The required CI matrix also runs on
  Apple Silicon (`macos-15`) and checks out the pull-request head SHA explicitly, so macOS proof is
  bound to the reviewed candidate rather than GitHub's temporary merge commit. Cross-platform
  fixtures canonicalize macOS temporary-directory aliases and set `TMPDIR` alongside `TMP` and
  `TEMP`, preserving the path-confinement and SQLite/WAL checks on Apple runners.

- **Cross-host plugin delivery observability**
  ([#89](https://github.com/hoklims/semctx/issues/89)): `semctx plugin-status [--json]` reports the
  five states that were previously conflated — the repository checkout, the public `stable`
  release, each host's marketplace snapshot, the versioned cache each host executes, and the
  version a running session loaded. Per host it carries the configured source and ref, the
  snapshot commit, the installed version and path, and `updateAvailable`. `UP_TO_DATE` is
  impossible unless the executed cache is proven equal to the public `stable` release; repository
  state is informative only and `repository.conveysDelivery` is the literal `false`. A version
  string is never proof on its own, because `main` and `stable` routinely carry the same SemVer at
  different commits — measured 2026-08-10, `main` at `1acf1f14…` and `stable` at `0173f893…`, both
  `0.1.17`: snapshot and cache runtime bundles are SHA-256-bound directly to immutable release
  witnesses, so jointly altered snapshot/cache bytes cannot impersonate stable and a locked cache
  cannot hide behind its version-keyed directory. Host-reported paths are accepted only when local
  and canonically confined to that host's own home — UNC/device and junction/symlink escapes are refused
  as `HOST_PATH_REJECTED` before any filesystem call, since reading one would be network egress —
  and host strings are stripped of control characters and URL userinfo so a hostile host cannot
  repaint a terminal verdict and a marketplace token cannot leak into `--json`. `verdict` and
  `delivery` stay separate dimensions and neither
  upgrades the other; exit status follows `delivery` (0 / 2 / 3). No supported host exposes the
  plugin version a running session loaded, so that state is reported as `unknown` with the host's
  activation action and is never inferred from the cache. The default probe performs no network
  call: it reports the local `origin/stable` witness but treats it as informational, because an
  unattested mirror cannot prove that no newer public release exists. Any requested missing host,
  failed query, malformed JSON, unreadable cache, or unattested release yields explicit `UNKNOWN`
  with a canonical reason code. The command never installs, updates, enables, promotes or advances
  `stable`; Semctx writes neither the inspected project nor host trees, although a queried host may
  keep its own process-usage bookkeeping. By default it performs no network operation at all,
  running host inventory queries and local reads only, while `--attest` additionally fetches the
  canonical release into a throwaway store it then deletes. Guidance
  emits the exact supported convergence path, identical to what `semctx install` performs.
  `publicRelease.authority` types the provenance as `attested-release`, `local-mirror`, `absent`
  or `unrecognised`, and only the first licenses `UP_TO_DATE`; an authority this build does not
  recognise fails closed. `--attest` adds the one step that leaves the machine, and its trust root
  is canonical rather than local: it resolves `https://github.com/hoklims/semctx.git` — a constant
  of the build, never the inspected project's `origin` — inside a throwaway repository created
  outside that project and with the ambient Git configuration removed, so no `url.*.insteadOf`
  rewrite, forged object, replacement ref, promisor remote or consumer repository can decide what
  the public release is. One deadline-bounded shallow fetch brings a single commit into that scratch
  store; transferred bytes have no hard ceiling, so the completed store is acceptance-capped before
  the version and per-host bundle digests are read. The store is removed whatever the outcome; it
  consequently works from any project, including one that is
  not a semctx clone. Each host is proven against its own plugin in that release and the two
  payloads must agree, so a release whose Codex and Claude bundles differ fails closed with
  `PUBLIC_RELEASE_HOST_ARTIFACTS_DIVERGED`. Offline, timed-out or malformed attestation degrades to
  `absent` rather than to the mirror. Every probe carries a deterministic time and output budget,
  enforced while it runs and across stdout and stderr alike, and exceeding either is refused whole
  as `HOST_QUERY_TIMEOUT` or `HOST_OUTPUT_TOO_LARGE` instead of being parsed as a prefix; local
  manifests and bundles are refused on their size before they are read. `--host auto|codex|claude|all` separates the two questions: `auto` omits a host that is
  not installed, while naming a host keeps its absence in the answer. Design:
  [ADR 0014](docs/adr/0014-plugin-delivery-is-observed-across-five-states.md).

### Fixed

- **Reuse verification across content-preserving commits and pushes**
  ([#127](https://github.com/hoklims/semctx/pull/127)): the guard binds proof to the complete source,
  index, configuration, and Git content state instead of invalidating it merely because a commit
  changed the repository object ID. A developer can verify, commit the same bytes, and push without
  a ritual reindex; hidden state, submodule drift, unsafe ref expansion, hooks, helpers, and
  transport retargeting still fail closed.

- **Ignore declarations that only moved to another line**
  ([#128](https://github.com/hoklims/semctx/pull/128)): diff impact now uses the coordinate side that
  owns the indexed declaration. Inserting lines above an unchanged export no longer reports
  `contract_changed_without_test`; insertions and edits inside the declaration remain visible for
  working-tree, staged, and commit-range verification.

- **Bind semantic authority to the sources actually analyzed**
  ([#102](https://github.com/hoklims/semctx/pull/102)): readiness and freshness refuse stale or
  incomplete source coverage instead of treating repository-level metadata as proof that every
  selected file was analyzed.

- **Start the MCP runtime from portable plugin paths**
  ([#100](https://github.com/hoklims/semctx/pull/100),
  [#106](https://github.com/hoklims/semctx/pull/106)): supported hosts no longer depend on an
  unexpanded or relative `SEMCTX_ROOT` when they launch the bundled server from another directory.

- **Clean persistent SQLite WAL sidecars**
  ([#114](https://github.com/hoklims/semctx/pull/114)): repository stores checkpoint and remove
  obsolete `-wal` and `-shm` files without deleting live database state.

- **Reconcile a converged Codex update behind an active-cache lock**
  ([#91](https://github.com/hoklims/semctx/issues/91)): on Windows, `codex plugin add` writes the new
  payload before archiving the one it replaces, so a live task holding the old cache entry makes it
  exit non-zero (`failed to back up plugin cache entry … os error 5`) even though the update landed.
  `semctx install` now re-reads the host on that signature and reports success with
  `cleanupDeferred: true` and `restartRequired: true` — but only once the expected plugin is
  installed, enabled and at the expected version, **and** the versioned cache entry Codex actually
  executes declares that version and holds three regular, non-empty runtime bundles whose SHA-256
  match the approved marketplace snapshot. The marketplace snapshot (`source.path`), the installed
  cache and the version a running session has loaded are treated as three distinct states.
  The override is bounded to Windows and to the exact codes `os error 5` / `os error 32`; unproven
  convergence, an unlocatable cache root, a malformed plugin list and arbitrary permission errors
  all stay blocking. The existing `os error 32` legacy-cleanup path is unchanged, outstanding work
  is listed additively under `deferrals` (several can coexist), and the superseded cache entry is
  retired by a detached, idempotent helper that renames before deleting — so a still-loaded cache is
  never partially removed. Before and after that rename, the helper re-reads Codex and aborts unless
  the expected version is still installed, enabled and selected; the expected version is never a
  target.

## [0.1.17] - 2026-08-10

### Fixed

- **Shareable `.semctx/config.json` across clones** ([#82](https://github.com/hoklims/semctx/issues/82)):
  `repositoryRoot` is no longer persisted (optional/ignored on load; always injected from the
  CLI/MCP call root). `.gitignore` policy now tracks `!.semctx/config.json` alongside
  `.semctx/semantic/`, so selection policy (`include` / `exclude` / blocking rules) can be
  versioned while `semctx.db` and other machine state stay local.
- **Release-pinned GitHub Action examples**: the generated preset and every copyable integration
  example now pin `hoklims/semctx/packages/github-action@v0.1.17`. Historical ADR and v0.1.0
  release notes retain their original references.

### Changed

- **`SETUP_READY` is fail-closed for all config versions** ([#73](https://github.com/hoklims/semctx/pull/73)):
  the legacy v1 short-circuit that treated analysis as ready regardless of coverage/freshness is
  removed. Agents must not see `SETUP_READY` when `indexHealth.coverage.status === "insufficient"`.

### Documentation

- **Configuration reference** ([#82](https://github.com/hoklims/semctx/issues/82)): document
  policy-only `config.json`, legacy `repositoryRoot` ignored on load, and gitignore tracking.
- **Public MCP contract review guide** ([#73](https://github.com/hoklims/semctx/pull/73)):
  `docs/contributing/public-mcp-contracts.md` (linked from CONTRIBUTING) implements ADR 0012 for
  contributors — PUBLIC_CONTRACT / DOMAIN_FEATURE / TRANSPORT_DX tiers (not Plane A/B/C), domain
  outcomes as structured results without handler-authored `isError`, and a self-check with
  common vs conditional sections.

### Added

- **Plugin-native workspace bootstrap over MCP** ([#73](https://github.com/hoklims/semctx/pull/73)):
  shared `setupRepository` in `@semantic-context/app-services` powers both `semctx setup` and the
  new confirm-gated `semctx_setup` tool, so agents can initialise `.semctx/` without a global
  package install. Default MCP calls are dry preflight; `confirm: true` runs config + semantic
  scaffold + index + check. Policy refusals (e.g. polyglot against an existing v1 config) and
  not-ready analysis return ordinary schema-valid structured results (`setup_refused` /
  `SETUP_NOT_READY`) with guidance — **not** handler-authored `isError` (ADR 0012). Agent success
  requires `kind === "setup"` and `verdict === "SETUP_READY"`. Readiness uses namespaced `verdict`
  values distinct from Plane C `READY`/`BLOCKED`. CLI `--json` emits the same envelope; live phase
  progress uses a shared `onPhase` port. The shared control skill documents the fail-closed agent
  policy. Global CLI remains optional for CI and non-plugin shells.
- **Split plugin runtime** ([#39](https://github.com/hoklims/semctx/issues/39)): one Bun build now
  emits `dist/semctx-mcp.js`, `dist/semctx.js`, and the fixed root `dist/semctx-shared.js` chunk for
  both host plugins. The generator requires Bun 1.3.13, rewrites build-checkout paths in every
  emitted JavaScript file, and rejects missing, stale, or extra artifacts; Claude Code can apply an
  installed update with `/reload-plugins`, with restart retained as the fallback.
- **Offline global CLI compatibility advisory** ([#35](https://github.com/hoklims/semctx/issues/35)):
  one shared bounded probe now powers `doctor --json` and the path-free
  `semctx_cli_compatibility` MCP preflight. Exact pre-1.0 version drift, absence, malformed output,
  timeout, and subprocess failure produce canonical non-blocking reasons plus an explicit manual
  upgrade command; Semctx never contacts a registry or installs from the advisory.
- **0.1.17 multi-language Plane A runtime**: config v2 can select and analyze mixed TypeScript and
  Python workspaces while preserving TypeScript compatibility. CLI/MCP `index-health` and `setup`
  report partial or insufficient analysis explicitly. Exact capability requirements, source/result
  binding, freshness, negative completeness, generic admissibility, and the app-services authority
  policy remain independent fail-closed gates.

## Historical cumulative notes (0.1.1–0.1.16)

Before v0.1.17, these notes accumulated under `Unreleased` instead of being cut into one section
per tag. They are retained verbatim as historical context and are not attributed to v0.1.17.

### Added

- **Cross-host top-down diagnosis**: the shared `semctx-control` skill now locates the highest
  broken contract from L6 strategy/constraints to L0 sealed observed hunks, records why higher and
  lower levels are excluded, and defines the smallest falsification check before substantial
  edits. Codex and Claude receive the same generated diagnostic contract; missing links,
  `STALE`, and `UNSEALED` never trigger an automatic reindex or reseal.
- **One-command onboarding and update**: `bunx semctx@latest install` detects Codex and/or Claude
  Code, adds or refreshes their Semctx marketplaces and plugins, prepares the current Git
  repository with the existing idempotent `setup` pipeline, and returns one readiness report.
  `--host`, `--skip-setup`, `--dry-run`, and `--json` cover targeted, machine-only, preview, and
  automated flows. Missing hosts, non-Git directories, partial failures, and unrelated marketplace
  name conflicts remain explicit and recoverable.
- **Stable marketplace channel and safe migration**: the release-managed marketplace is named
  `semctx-stable`; `semctx install` automatically migrates the legacy
  `semctx-control@personal`, interim `semctx-control@semctx`, and Claude `semctx@semctx`
  registrations only after the replacement is installed and verified. A different marketplace
  source is never overwritten.
- **Portable npm release pipeline**: the npm CLI build now uses the same portable TypeScript-path
  rewrite and colocated `typescript-lib` declarations as the plugins. A foreign-directory package
  smoke proves `--version` and a real `setup`. Tag-driven publication is version-gated,
  test-gated, plugin-artifact-gated, publishes npm first, then advances the `stable` plugin branch
  and creates the GitHub Release. It is ready for npm trusted publishing with OIDC provenance.
- **Plugin-bundled CLI** (`dist/semctx.js`): Claude Code and Codex plugins now ship a portable Bun
  CLI next to `dist/semctx-mcp.js`, built from the same `plugin:build` pipeline, so a
  marketplace/plugin update keeps MCP and CLI in lockstep. Global `semctx` remains optional for CI
  and non-plugin shells (#35). Packaged CLI smoke covers `setup` / `doctor` /
  `verify diff --dry-run` outside the checkout.
- **Correct plugin-root resolution**: skills use the `${CLAUDE_PLUGIN_ROOT}` **placeholder**, which
  Claude Code substitutes into skill content at load time (regex `/\$\{CLAUDE_PLUGIN_ROOT\}/g` — the
  braces are part of the syntax). The guard hook resolves and shell-quotes the bundle path itself
  instead of emitting a deferred `"$CLAUDE_PLUGIN_ROOT/…"`: the variable is exported to hook and MCP
  processes only, never to the agent's shell, where an unexpanded reference silently collapses to
  `bun "/dist/semctx.js"`. `guardDecision` is pure (no env read, no filesystem access); command
  resolution lives in `verifyRecordCommand`. `plugin-parity` fails on any bare `$CLAUDE_PLUGIN_ROOT`
  in a shipped file; the guard end-to-end test replays the printed command in a shell stripped of
  the variable.
- **Release version SSOT**: npm CLI (`apps/cli`) aligned to the plugin/MCP release (`0.1.10`);
  `plugin-parity` asserts CLI package version matches marketplace plugins; `semctx --version` and
  `doctor` report the CLI version (`doctor --json` gains a top-level `version`); skills document a
  shell CLI resolution ladder for hosts that do not substitute the placeholder (#35 residual).
  `--version` / `version` print the package version and exit 0 only when that is the command —
  they do not short-circuit a real subcommand such as `verify`.
- **Codex shell fallback**: the shared skill dropped the `bun ./dist/semctx.js` rung. That path
  assumed the agent's cwd was the plugin package root; on Codex the shell runs in the user's
  repository, so the rung could never resolve.
- **Host-generated CLI ladder in the control skill** (#40 option A): one authored template
  (`plugins/shared/skills/semctx-control/SKILL.md`) holds the host-neutral workflow contract;
  `plugin:build` fills a marked host region per plugin. Claude gets the `${CLAUDE_PLUGIN_ROOT}`
  plugin-CLI rung; Codex gets only global `semctx` instructions. `plugin-parity` asserts the
  shared body is still byte-identical after stripping the host region, forbids any
  `CLAUDE_PLUGIN_ROOT` in the Codex skill/manifest/MCP config, and `plugin:check` fails on a stale
  generated skill.
- **Machine-generated agent workflow contract** (P3,
  [#28](https://github.com/hoklims/semctx/issues/28)): `AgentWorkflowContractV1` is the strict,
  versioned source for the complete Codex/Claude lifecycle from repository inspection through
  framing, scope binding, altitude authority, refinement, actual-diff reconciliation, composed
  verification and handoff. Every stage declares its MCP surface, write effect, condition and need
  for user write scope. The policy is fixed to shadow mode, blocking disabled, `no_op` for
  repositories without Semctx and `executionAuthority: "none"`. `plugin:build` renders this machine
  contract into both host skills; parity tests reject reordered/missing stages or stale host leaves.
- **CI runs the full suite**: `plugin-runtime` now runs `bun run test` instead of a three-file
  selection that skipped the guard-hook and CLI tests gating plugin packaging.

- **Explicit control freshness verdict**: read-only CLI `semctx status` and MCP
  `semctx_control_status` report `FRESH`, `DIRTY_KNOWN`, `STALE`, or `UNSEALED` from the persisted
  index snapshot. Trace rejects stale/unsealed inputs and migration planning returns a structured
  fail-closed blocker before consuming them.

- **Control freshness seal**: indexing atomically binds Git `HEAD`, the complete tracked/untracked
  working delta, the direct analyzer-input manifest (including Git-ignored inputs), Plane A graph,
  Plane B model, repository root, store schema and producer version.
  `semctx index --json`, CLI Plane C reports and equivalent MCP reports expose the same strict,
  domain-separated SHA-256 attestation that the separate status preflight evaluates.

- **Semantic Reconstruction Control Plane (Plane C, read-only)**:
  - `@semantic-context/control-model`: L0-L6 coordinates, explicit coverage, architecture
    snapshots/deltas, proof attestations, migration states/steps and versioned authorization reports.
  - `@semantic-context/control-engine`: deterministic lift/lower/impact/explanation traversal,
    current/target comparison, shadow-first migration planning and fail-closed step/deletion policy.
  - CLI `semctx control trace` / `control plan` and MCP `semctx_control_trace` /
    `semctx_control_plan`, backed by a strict read-only SQLite reader.
  - A bounded project intent kernel under `.semctx/semantic/project/**`; sibling local scaffold files
    remain ignored and the default full-semantic gitignore policy remains compatible.
  - Architecture contract: `docs/architecture/control-plane-v1.md`.
  - Repo-local Codex plugin `semctx-control`: MCP registration, an implicit proof-honest workflow
    skill, a local marketplace entry, and an installation/agent-usage guide.
  - Codex and Claude Code now share one byte-identical `semctx-control` workflow contract across
    Planes A/B/C, including the generic project demo objective, verdict namespaces and
    `READY`-is-not-authority rule. The Claude plugin gains a validated local marketplace manifest
    and loads the same committed `dist/semctx-mcp.js` as Codex (no separate launcher); its skills,
    hook and MCP server live in Claude Code's standard auto-discovery locations and validate as
    installable components.

- **Semantic layer (Plane B)** — authored intent beside the derived repository graph (ADR 0009):
  - `@semantic-context/semantic-model`: `SemanticNode` / `ChangeContract` types, statuses,
    relations, deterministic ids, Zod boundary schemas.
  - `@semantic-context/semantic-dsl`: a tolerant line/indentation `.sem` parser with file/line/column
    diagnostics, a deterministic idempotent formatter, and `symbols` / `ascii` renderers (glyphs are
    a view — never required to parse).
  - `@semantic-context/semantic-engine`: Git-versioned `.semctx/semantic/**` file store, repository
    link resolution + stale detection, a bounded deterministic **semantic slice** (explicit scopes
    only — not code search), proof-carrying **change contracts** with a composed `change verify`
    (VERIFIED / PARTIAL / BLOCKED / STALE), and `handoff` / `resume` working deltas.
  - CLI: `semctx semantic <init|check|inspect|render|format|slice|handoff|resume>` and
    `semctx change <open|update|inspect|verify|close>`. `change verify` **composes** `verify diff`
    (via the extracted `computeVerifyReport`) and is never more optimistic than the data.
  - MCP: advisory tools `semctx_semantic_slice`, `semctx_change_open`/`_update`/`_verify`,
    `semctx_semantic_inspect`, `semctx_handoff`, `semctx_resume`; a `semctx-semantic` skill. The
    first-class `semctx_verify_change` and the guarded hook are unchanged.
  - Config: optional, additive `semantic` policy block on `.semctx/config.json`.
  - `.gitignore` policy refined so `.semctx/semantic/` is tracked while the rest of `.semctx/` stays
    local (migrates a blanket `.semctx/` rule).
  - Docs: semantic-layer-v1, semantic-model, change-contracts, the Claude Code integration guide, a
    reservation walkthrough, and ADR 0009.

- **Task framing as a standalone agent primitive** (P3, [#28](https://github.com/hoklims/semctx/issues/28)):
  `semctx control frame-task` and MCP `semctx_control_frame_task` compile a diagnostic `TaskEnvelope`
  and resolve its repository bindings without requiring a plan. Previously the only agent path was
  `plan-change`, which demanded expectations and a `rollbackDescription` before reporting whether the
  anchors resolved at all — so the model had to assemble the whole control-plane payload up front and
  guess. The envelope returned by the framing step is byte-identical to the one the planning bundle
  embeds for the same inputs, asserted by test. `certifying: false`,
  `executionAuthority: "none"`, no writes and no caller-selected Git refs. The focused scope and
  target-proposal slices are described below; host lifecycle work remains open on #28.

- **Focused target proposal primitive** (P3, [#28](https://github.com/hoklims/semctx/issues/28)):
  CLI `semctx control target-propose` and MCP `semctx_control_target_propose` accept only target
  content. The shared application boundary derives the exact current commit and repository-graph
  seal from a `FRESH` control state, fixes authorship to `agent`, then creates one immutable
  Git-versioned `proposed` artifact. Callers cannot inject source refs or claim human authorship.
  The result is non-certifying with `executionAuthority: "none"`; review remains the only path to an
  `accepted` revision.

- **Required-altitude authority policy** (P3, [#28](https://github.com/hoklims/semctx/issues/28)):
  one canonical table turns a change's abstraction altitude into the authority it requires — L0-L1
  `autonomous`, L2 `constrained`, L3 `reviewed_plan`, L4-L6 `human_authority` — with obligations
  accumulating as a strict superset at each step. Exposed identically as CLI
  `semctx control authority` and MCP `semctx_control_authority`, so both hosts derive the regime
  from the same contract instead of restating it. Autonomy is a conjunction of the regime and a
  trusted preflight: a `STALE` or `UNSEALED` verdict withdraws autonomous write at every altitude,
  including L0. The report carries `executionAuthority: "none"`; it names the authority a change
  requires and never grants it. Host lifecycle integration, handoff v2, telemetry and shadow
  enforcement remain open on #28.

### Changed

- `SemctxConfigSchema` gains an optional `semantic` object (backward-compatible; pre-semantic configs
  still validate, and a `semantic` block is no longer silently stripped).
- `verify diff` internals: the report computation is extracted into a reusable `computeVerifyReport`
  so `change verify` composes it verbatim (no behaviour change to `verify diff`).

### Fixed

- **MCP tool failures now cross one bounded, non-leaking boundary.** Input, handler, observer, and
  output-contract failures are normalized as `isError: true` JSON text with a stable code and a
  fixed public message; they never expose raw exception text, Zod diagnostics, repository paths,
  trace data, or successful `structuredContent`. Tool input keeps the same advertised JSON Schema,
  but is now gated fail-fast and parsed by Zod inside `ToolRegistrar`, so oversized SDK validation
  diagnostics cannot bypass the canonical envelope. Read-only, writer, Explorer, legacy stdio, and
  2026 stdio calls share the same behavior.
- **Guarded Git scope now fails closed** (#47): unexpanded cwd paths in `cd` / `git -C` and Git
  repository retargeting through direct or `env`-wrapped `GIT_DIR`, `GIT_WORK_TREE`, related
  repository-state environment, `--git-dir`, `--work-tree`, namespaces, bare mode, or
  `core.worktree` / `core.bare` config are rejected as non-isolated. A guarded session remains
  authoritative when the command's target cannot be resolved structurally, so the hook never
  compares one repository's verification hash before committing or pushing another.
- **The freshness preflight always returns a verdict.** `semctx status` and `semctx_control_status`
  raised `CONFIG_INVALID` ("semantic model cannot be projected into Plane C") instead of reporting a
  verdict when the authored model carried error-severity diagnostics, duplicate ids, or
  error-severity lifecycle findings. Callers received an untyped transport error, so a fail-closed
  consumer could neither proceed nor prove it had to stop — and the same drift also blocks
  `semctx index`, leaving no supported way to learn what needed repairing. Two `UNSEALED`-family
  reason codes now carry the classification: `SEMANTIC_MODEL_INVALID` and
  `SEMANTIC_LIFECYCLE_INVALID`. Other Plane C operations still refuse the projection; only the
  preflight's answer changed. Existing verdicts, seals and reason ordering are unaffected, and
  `canRunHighRiskControl` stays `false` for both new reasons.

## [0.1.0] - 2026-07-04

First public release. The GitHub Action is referenced as
`hoklims/semctx/packages/github-action@v0.1.0` (no `v1` moving tag until the Action contract is
declared stable).

### Added

- `verify diff --base <ref> / --head <ref>`: analyse a real merge-base range for CI. Fails
  cleanly (`GIT_BASE_UNAVAILABLE`) when the base is not available locally; never fetches implicitly.
- `verify diff --format text|json|github`. `json` is a **stable, versioned** report
  (`schemaVersion 1`, ADR 0008); `github` emits workflow annotations.
- `verify diff --fail-on block|warn|none`, `--output <path>` (atomic write), `--dry-run`,
  `--record` (writes `.semctx/verification-state.json` for the guarded hook).
- Severity tiers `strict` (BLOCK) / `advisory` (WARN), and a `critical_contract_changed_without_test`
  rule for `critical`/`security`-tagged exported contracts.
- **GitHub Action** (`packages/github-action`): composite action + Node adapter — annotations, job
  summary, outputs, PASS/WARN/BLOCK gate. `contents: read` only, no PR comments, no secrets.
- **Claude Code plugin** (`plugins/claude-code`): MCP (`verify_change`, `inspect`), a verify skill,
  and an opt-in guarded hook (diff-hash gated, blocks only `git commit`/`git push`).
- `init --preset github-claude`: preview-first bootstrap (`.semctx/config.json`, CI workflow,
  Claude note, optional dev container). Never overwrites without `--force`.
- Contributor **dev container** (`.devcontainer`).
- Documentation: getting started, CLI and configuration references, integration guides
  (GitHub Actions, Claude Code, guarded mode), pre-commit hook.
- ADRs 0006 (Action packaging), 0007 (guarded hook), 0008 (versioned machine output).

### Changed

- Repositioned the product as a **repository change-impact analyzer** built around `verify diff`
  (ADR 0005). The `task → ContextPack` retriever is withdrawn as a primary retriever after a
  comparative evaluation (`benchmarks/change-impact-eval`); it remains in the tree as experimental.
- Ordering is byte-identical across environments (code-unit comparison; ADR context in the
  decision log).

### Security

- GitHub Action passes all user-controlled inputs through the step `env:` (no `${{ }}` template
  interpolation into run scripts) to prevent Actions injection.

[Unreleased]: https://github.com/hoklims/semctx/compare/v0.3.5...HEAD
[0.3.5]: https://github.com/hoklims/semctx/compare/v0.3.4...v0.3.5
[0.3.4]: https://github.com/hoklims/semctx/compare/v0.3.3...v0.3.4
[0.3.3]: https://github.com/hoklims/semctx/compare/v0.3.1...v0.3.3
[0.3.1]: https://github.com/hoklims/semctx/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/hoklims/semctx/compare/v0.2.1...v0.3.0
[0.2.1]: https://github.com/hoklims/semctx/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/hoklims/semctx/compare/v0.1.20...v0.2.0
[0.1.20]: https://github.com/hoklims/semctx/compare/v0.1.19...v0.1.20
[0.1.19]: https://github.com/hoklims/semctx/compare/v0.1.18...v0.1.19
[0.1.18]: https://github.com/hoklims/semctx/compare/v0.1.17...v0.1.18
[0.1.17]: https://github.com/hoklims/semctx/compare/v0.1.16...v0.1.17
