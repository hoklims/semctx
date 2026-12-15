# ADR 0013 — Govern public changes with one local gate and one required CI result

The fixed PR matrix and mandatory local full-gate clauses below were superseded by
[ADR 0031](0031-change-scoped-ci-gates.md). The release-source gate and authority boundaries remain active.

- Status: accepted
- Date: 2026-08-02
- Related: ADR 0006 (GitHub Action), ADR 0008 (versioned machine output),
  ADR 0012 (stable MCP surface)

## Context

Semctx accepts external contributions across application services, CLI, MCP, plugins, generated
runtimes, and repository governance. The repository already documents its package boundaries and
tests compilation, behavior, and plugin parity. Those controls did not make the contribution
contract operational:

- local validation was split across several commands;
- pull-request workflows repeated the full test suite and exposed several independent, advisory
  results;
- `main` did not require a pull request or a stable CI result;
- no pull-request template classified public-contract risk;
- no ownership file routed architecture-sensitive changes to the maintainer;
- mutable action tags and disabled dependency alerts left avoidable supply-chain gaps.

Static analysis can reject mechanical defects. It cannot decide which layer owns a policy, whether
a public contract changed, or whether an accepted ADR must be revised. Contributor autonomy
therefore needs both executable gates and an explicit human authority boundary.

## Decision

### One contributor gate

`bun run verify:pr` is the canonical pre-PR command. It runs, in fail-fast order:

1. committed, staged, and unstaged diff-hygiene checks;
2. TypeScript typechecks, ESLint, Ruff, and GitHub Actions analysis;
3. Python compilation and the repository-owned portability smoke test;
4. generated plugin-runtime and cross-host parity checks;
5. the full Bun test suite.

Targeted commands remain valid during iteration. They never replace the canonical gate in PR
evidence. The release workflow invokes the same gate without a branch-diff comparison before it
publishes.

### One required CI result

Pull requests and pushes to `main` run the canonical gate on Ubuntu and Windows. A uniquely named
aggregate job, `semctx-required`, succeeds only when the complete matrix succeeds. It has no path
filter and remains stable even if internal CI jobs are reorganized.

GitHub `main` protection requires a pull request, an up-to-date successful `semctx-required`
result, resolved review conversations, and blocks deletion and force-push. Because the repository
currently has one write-capable maintainer, the ruleset does not require an approval or CODEOWNER
approval: either requirement would deadlock maintainer-authored changes. CODEOWNERS routes review;
external contributors still cannot merge their own work. The review requirement must be revisited
when a second eligible maintainer exists.

### Risk-to-authority routing

Every PR selects its highest applicable tier:

- `ROUTINE`: demonstrably behavior- and contract-preserving maintenance, including mechanical
  updates on governed files when public semantics are unchanged;
- `DOMAIN`: application behavior behind an existing public contract;
- `GOVERNED`: behavior, compatibility, packaging semantics, or enforcement changes to public
  machine contracts, authority/root policy, agent workflow, plugins, CI, or release delivery.

Governed changes require an accepted design before implementation. The accepted ADR is the design
authority, the machine source of truth implements or generates it, and the contributor guide
explains the evidence expected from a PR. Guides and transports must not duplicate feature policy.

For every new or materially modified flow, application services own use-case coordination and
complete transport-facing reports. Pure domain evaluation remains in the appropriate engine. CLI
and MCP validate transport inputs, invoke the shared use case, and project its result without
recreating policy or report semantics.

This rule is prospective. The historical context-preparation paths in
`apps/cli/src/commands/context.ts` and `packages/mcp-server/src/tools.ts` still contain direct
coordination and are explicit maintainer-owned debt. Unrelated contributions do not have to
migrate them. A material change to either flow must address the affected boundary or use an
accepted bounded migration plan. Issue
[#77](https://github.com/hoklims/semctx/issues/77) owns the cross-transport migration.

### Native supply-chain controls

- Workflow actions are pinned to full commit SHAs and retain same-line release comments.
- Dependabot maintains Bun, Python quality tools, and GitHub Actions without automerge.
- Dependabot alerts and security updates are enabled.
- CodeQL advanced setup analyzes Actions, JavaScript/TypeScript, Python, and Rust with build mode
  `none` and default queries, independently of the required contributor gate. Its configuration
  excludes only frozen research copies under `docs/research/**/vendor/**` and
  `docs/research/**/authority/**`; maintained product code, tests, and scripts stay in scope.
  An administrator must disable default setup when merging the advanced workflow so its uploads
  can be accepted.
- `zizmor` statically audits repository workflows as part of quality validation.

### Native release amendment (2026-12-12, accepted for v0.5.0 through v0.5.3)

The npm launcher and both plugins need the native archive on first use. Waiting for
successful plugin installation before making the archive public creates a dependency
cycle. The delivery sequence in `.github/workflows/release.yml` takes precedence over
the historical ordering in ADR 0014 for these releases. The v0.5.0 workflow
stopped before packaging. The v0.5.1 matrix also stopped before packaging.
For v0.5.2, ADR 0031 requires the six source checks on the release branch and
again on the tag before distribution. The v0.5.2 prerelease stopped before
npm because GitHub rejected the composite Action's unpinned report uploader.
The v0.5.3 candidate retains the same delivery sequence and exercises the
report upload on the preparation branch. Release authorization remains separate.

Read-only verification and platform builds produce four archives, `checksums.sha256`,
`release-manifest.json` and a universal npm tarball with the release commit as `gitHead`.
A dedicated job with `contents: write` stages the six downloads as a public prerelease
on the existing annotated tag. It has no npm authority. All six public files must match
the locally verified artifacts byte for byte before npm publication. A retry never
replaces an existing asset. A missing file, failed download or mismatch stops publication.
The four supported runners must install the packed launcher and exercise the release
before publishing it. A tagged Action must refuse a failed download or integrity check.

Only the isolated publisher receives `id-token: write`. It verifies and publishes the
transferred npm tarball without a checkout or repository scripts. After registry identity
and fresh Codex and Claude Code delivery both pass, the final promotion job can
fast-forward `stable` and promote that prerelease. It alone may modify `stable`.
A failed candidate leaves the previous plugin channel available. Keep the prior version
pinned for rollback and preserve all previous release assets. A published version with
different bytes requires a new version. See [publishing](../publishing.md).

Test the job dependencies, disjoint permissions, retry identity, corrupt and missing
downloads, generated Action pin and real launcher startup. Keep host installation and
activation in an existing session as separate observations.

### Generated launcher version changes (accepted 2026-12-12)

The two plugins each ship the same CLI and MCP launchers. Their generated
`dist` files are outside normal discovery. The native verifier may establish
one narrower fact on a fresh, bound v2 `globs-v1` Git range. All four files
must exactly reproduce the approved launcher templates at the two revisions,
with only a forward release version change. Require a complete inventory of
regular Git blobs, an unchanged pinned generator and consistent CLI and plugin
manifests. Verify Git objects locally without executing repository code.

The machine source remains `scripts/build-plugin-runtime.ts`. Bind the Rust
comparison to reviewed SHA-256 digests of the generator and its two outputs
with the version string removed. A generator or template change requires
separate review and new evidence before updating these digests. Preserve
the four paths in the report. Report the limited provenance as an advisory
`analysis_scope_incomplete` finding and an explicit JavaScript unknown.
This proof supplies neither JavaScript facts under ADR 0034 nor evidence
that a host ran. Keep the existing binding gates, other findings, qualified
profile and two-host release proof unchanged.

Missing evidence, partial sets, extra bytes or unsupported inputs keep the
ordinary missing-coverage block. Check both versions against the generator,
exercise actual CLI and MCP entry points, and test tampering on either side,
stale state and unrelated missing paths. No report schema or host path
changes. Earlier verifiers continue to refuse these unindexed paths. Removing
the specialized proof restores that behavior without a data migration.

## Rejected alternatives

- Mandatory local Git hooks: bypassable and an additional installation lifecycle.
- A custom architecture-policy bot: privileged, fallible, and disproportionate to the repository.
- Blanket CODEOWNERS: it would turn routine contributions into a maintainer bottleneck.
- Required signed commits, merge queue, or deployment gates: no current failure mode justifies the
  contributor cost.
- More formatter or linter rules as an architecture control: they cannot establish contract
  ownership or semantic compatibility.

## Consequences

Contributors receive one local command that matches the required repository verdict and a PR form
that makes architectural uncertainty visible before review. CI uses fewer duplicated runner
minutes while preserving cross-platform proof. Public-contract changes remain maintainer-led
without centralizing all implementation work.

The aggregate check name and ruleset are now compatibility surfaces. Renaming the check requires a
staged ruleset migration. A green gate remains necessary but not sufficient evidence for a
`GOVERNED` change; its ADR-specific negative, adversarial, parity, and real-process tests remain
part of review.

Risk classification is effect-based rather than path-based. CODEOWNERS routes review on sensitive
files, but a generated refresh or other mechanical edit with proof of unchanged contract may stay
`ROUTINE`. Conversely, a one-line semantic change to a governed surface is `GOVERNED`.

## Verification

Acceptance requires:

- unit and temporary-repository tests for the verifier and its diff hygiene;
- structural tests for workflow triggers, permissions, action pins, matrix, and aggregate result;
- `bun run verify:pr` green on Windows locally and on both GitHub-hosted CI lanes;
- a successful `semctx-required` run before the ruleset makes that exact context mandatory;
- live confirmation that Dependabot security controls and the `main` ruleset are active, and that
  the CodeQL advanced workflow successfully uploads analyses for all four configured languages.

## Amendment — native release targets (accepted 2026-12-15)

For future tags, the [Windows and Linux decision](0031-change-scoped-ci-gates.md)
replaces the preceding four-archive requirement. Each of Linux x64, Linux ARM64
and Windows x64 must build and install successfully. The public prerelease must
contain exactly those three archives, `checksums.sha256` and `release-manifest.json`.
Compare all five files byte for byte before publication and promotion. All six
source groups, the two extension checks and the permission boundaries remain
mandatory. Never remove an archive from an existing tag.
