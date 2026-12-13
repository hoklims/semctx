# ADR 0034 — Opt-in JavaScript static ESM analysis

- Status: accepted
- Date: 2026-10-09
- Related: [ADR 0010](0010-multilanguage-plane-a-capability-and-authority.md)

## Ordinary mixed indexing in the private CLI (2026-12-13)

The maintainer requested ordinary indexing on four real repositories. Apply
ADR 0010's distinction between current inputs and per-source eligibility and
ADR 0038's structural Rust boundary. The installed binaries, qualified mode,
and explicit navigation-only mode keep their contracts.

- Use the pinned compiler and a distinct ordinary mixed request for v2 glob
  selections containing Python or Rust. Capture nested package metadata,
  configuration inputs and resolved dependencies inside the repository.
  Keep the ordinary entry, byte, path and compiler limits. Never retry a
  refused ordinary analysis in partial mode.
- A complete inventory with reproducible facts can be sealed. TypeScript
  syntax errors still abort publication. Unavailable inherited configuration,
  unsupported module settings and Rust files without a unique Cargo target
  remain explicit per-file outcomes. A failed Rust parse takes precedence
  over unknown ownership. Exclude unsupported Rust files from ordinary facts.
  Navigation-only indexing can still show their structural declarations.
- Reconstruct the exact input, workspace, graph and capability evidence for
  health and changes. Freshness describes the captured bytes. No new negative
  evidence, qualified capability or permission to rely on failed files is
  granted. A clean empty diff can pass. Incomplete changed scopes must warn
  or block. Never record a mixed result with failed or unsupported inputs.
- Check clean and edited copies, configuration drift, malformed TypeScript,
  unsupported Rust ownership, partial-store protection and qualified refusal.
  Rollback consists of disabling the private feature and rebuilding the index.

## Private mixed-source extension (accepted 2026-12-13)

The maintainer requested real-project trials and correction of the remaining
coverage and Windows differences. This extension supersedes the file-only
declaration limit below for explicit partial navigation. It leaves the public
binary, qualified selection, default repository configuration and verification
recording unchanged.

- Use the already bound compiler to inventory declarations, including explicit
  exports. Bind each outline to the exact source. Preserve parse failures.
  Structural evidence grants neither executable calls nor negative completeness.
- Ordinary v2 partial navigation can select JavaScript and Rust and need not
  include TypeScript. Use the existing Rust extractor with its pinned grammar.
  Retain limitations for macros, conditional compilation and unresolved
  navigation. No unsealed database can authorize a control operation.
- Only private partial discovery with Rust enabled can use 40 MiB of captured
  sources and 48 MiB of discovery output. Keep the 30 second compiler deadline.
  Compare the original selection separately from the extended Rust selection.
- For an ordinary committed range only, an exact Git clean-conversion witness
  may explain a Windows LF/CRLF difference. Recheck the witness before returning.
  Preserve the actual file bytes and status. Unknown conversions, real edits,
  mismatched revisions, staged work and missing evidence cannot use this rule.
- Exercise both valid and malformed declarations, Rust and mixed projects,
  the four line-ending combinations and independent edits. Preserve historical
  differences, all eligibility refusals and the separate qualification contract.
  Rollback is by disabling the private build.

## Private native comparison amendment (accepted 2026-12-13)

The maintainer approved a separate identity for the native implementation
and explicit refusal of malformed source. Keep the 0.5.3 behavior and its
original comparison results visible. Do not recover a successful index from
the compiler's refused terminal, even for v1. A syntax error must explain
the affected source, leave any previous index intact and create no new index.

The private build links the Rust adapter into the CLI and pins the native
compiler's SHA-256 at build time. It checks the program before executing it
and after capture, and verifies the SDK against its checked-in descriptor.
There is no selection by repository settings, environment at runtime or a
producer's own declarations. No fallback to the bundled Bun analyzer.

Only a current, fully reproduced ordinary v2 glob snapshot may qualify for
the private compiler's own TypeScript or JavaScript requirements. Reconstruct
the facts, scope, capability profiles, discovery, workspace and source
binding with the pinned producer. Require the exact stored snapshot, matching
configuration and fresh Git identity. Reject missing, stale or inconsistent
evidence. Retain the warning for missing negative completeness. No partial
JavaScript producer gains a capability. Qualified selection remains outside
the experiment.

For index publication, the ordinary private implementation can reproject
workspace membership from the verified graph and freshly captured package
identity, provided the complete captured inputs match. Keep the second
physical capture, Git, semantic model, configuration and generation checks.
Test replacement of the compiler, source and manifest drift, unsupported
syntax, altered profiles, the unchanged public policy and both transports.
This amendment does not qualify the compiler, change the public build or
authorize a package release. A production switch still needs R0, the
cross-platform evidence and the remaining product acceptance work.

## Mixed projects and explicit partial indexing (accepted 2026-12-13)

The owner requested a full run on the booking example and Semctx itself.
Ordinary v1 and v2 projects in the private build can compose TypeScript
with native document and migration occurrences. Require full replay to
recognize the private identities in index health. Preserve disagreement,
missing authored targets, all evidence and incomplete coverage.

The self-hosting repository intentionally contains invalid source and type
declarations. Only in the private CLI, an explicit `index --allow-partial
--json` on an ordinary v2 glob selection can create a **navigation-only**
index. Keep the failed source and declarations in the inventory. Preserve
the compiler's refused terminal and require its exact diagnostic and
coverage accounting. A declaration gives its file identity only. Report
per-source Python limitations from the native parser, including dynamic
imports and search path changes. Do not copy parser errors from another
implementation. Keep differences in the reference comparison.

The partial path may create a new database or refresh a partial one.
It must refuse an existing ordinary index, the qualified profile and
verification recording. Never publish a control snapshot for partial
results. Keep status unsealed and verification blocked even for a clean
worktree. Regular indexing still refuses malformed TypeScript. This
decision gives no production authority or formal qualification credit.

## Decision

Version 2 selection can explicitly enable `languages.javascript: "on"` and select
`.js`, `.mjs`, `.jsx` and `.cjs`. Version 1 retains its existing selected file set.
Extension recognition is discovery, not completed analysis.

The existing pinned TypeScript 5.9.3 compiler extracts JavaScript function and class
declarations, function-valued variables, imports, static reexports and resolved
calls in the same program as TypeScript. Literal dynamic imports produce genuine
module dependency edges. Mixed calls traverse in both language directions; the
regression fixture proves three inbound call hops under an inherited tsconfig and
an internal paths alias. Runtime `.mjs` sources remain the dependency endpoint when
a `.d.mts` declaration companion is present. Named local export clauses are read
through the compiler export table, including alias bindings.
That runtime redirection does not extract or qualify the companion's API/dependency
facts. Configuration v2 reports repository declarations as unsupported, and the
named ESM profile refuses declaration-bearing scope (ADR 0035). The separately
eligible public mixed fixture contains no declaration companion or CommonJS source.

Named exported non-function variables are recorded in module `staticExports`
metadata as a JSON string containing their names and declaration kinds. These are
module export facts, not invented function nodes or resolved variable-reference
edges. Ordinary graph metadata remains scalar and graph schema remains unchanged.
Module `staticModuleLinks` metadata separately records resolved, external and
unresolved module specifiers. Node builtins and installed dependencies under
`node_modules` are explicit external links. Unknown bare package aliases remain
unresolved and partial, rather than being silently classified as external.

JavaScript capabilities use producer identity
`@semantic-context/ts-analyzer/javascript`, version `0.1.0`, compiler dialect
`5.9.3` and resolution semantics `javascript-static-esm-v1`. They register complete
producer-declared static facts only. Partial JavaScript facts have no consumer
capability registration and cannot admit a change. Negative evidence remains
ineligible: this vertical does not prove the absence of tests or all runtime paths.

Parsing failures, including TypeScript-only annotations in JavaScript files, are
terminal failed outcomes. CommonJS, computed dynamic imports, dynamic evaluation,
dynamic scope, computed calls, unresolved relative imports and exported
destructuring remain explicit diagnostic limitations. CommonJS extensions are
discovered and reported but are not included in the qualified ESM profile.
TypeScript parsing failures and invalid tsconfig options are also terminal failures
in version 2; compiler syntax recovery must not count as completed analysis.

Nearest tsconfig options, inherited `extends`, `paths` and `baseUrl` inform mixed
module resolution. Resolver configuration is read fresh, with no process-global
configuration cache. Qualification must bind those configuration inputs and
withdraw admission after they change. The analyzer does not create missing built
outputs or establish arbitrary package/workspace aliases by directory name.
Configuration outside the repository boundary, including inherited `extends`,
is reported explicitly and cannot support a qualified positive result.
The qualified profile uses ESNext/Bundler when module settings are absent and
refuses explicitly incompatible direct or inherited settings, including NodeNext,
Node16 and CommonJS. Those semantics are not silently replaced by defaults.
Mixed JavaScript/TypeScript extraction uses one compiler Program. Explicit worker
requests fall back to a single Program with a reported reason, preserving alias
and declaration-companion semantics across the full selected source set.

## Evidence and boundaries

The independent Plane-A operation registry admits the 22 declared JavaScript
fact kinds only for configuration v2, compiler dialect 5.9.3 and static
`verify` / `change` analysis. Capability and completeness checks still reject
partial CommonJS, computed imports and parsing failures. This registration
grants no approval, execution, merge or deployment authority.

Public fixtures contain only generated, anonymous sources. The JavaScript
discovery regression fails on the previous source because all four JavaScript
variants are absent from analyzed files. It passes after real symbol/call/module
extraction. Runtime regressions separately demonstrate recovered-AST rejection,
partial capability denial, mixed alias/companion resolution and transitive calls.

CLI, MCP and packaged-consumer qualification, exact source/configuration identity,
change coverage and index freshness remain responsibilities of the shared
admission path. This analyzer ADR does not itself declare a consumer ready, an
installed package, an active session, executed tests or functioning pipeline.
Static PASS is not runtime or pipeline evidence. Approval gates, brokers and
shared agent policy are outside this change.

## Amendment — path mapping in TypeScript-only graphs (2026-10-14)

Status: proposed; awaiting maintainer acceptance with the pull request that implements it.
Issue: #354.

A version 2 repository that imports by tsconfig `paths` alias and selects no JavaScript indexed
with no `imports` edge, no cross-file `calls` edge and no test link: the TypeScript-only
extraction resolved every specifier with the analyzer's fixed Bundler options and never read
the nearest tsconfig, which this ADR applied only to mixed graphs. Impact and verification
then returned empty sets that read as "no dependents".

- **Rule.** Under configuration v2, with no retained snapshot and no JavaScript root, a
  non-relative specifier written in a selected file and governed by that file's nearest
  tsconfig `paths` or `baseUrl` (`extends` included) is resolved with those two fields over the
  historical Bundler options, by the resolver and by the Program the checker uses. Nothing else of
  the configuration is applied. The mapping only adds a repository module: a specifier no mapping
  governs, one the mapping cannot reach, one that resolves to an installed package and one that
  resolves to nothing under confinement (a `node_modules` hoisted above the analyzed root) keep
  the historical resolution, with the usage mode the compiler applies to the import form. A
  configuration whose selected files are governed by neither field leaves the extraction
  byte-identical.
- **Selected files.** Only imports written in a selected file are mapped. A file the Program
  loads through an alias without being selected keeps the historical resolution for its own
  specifiers: its tsconfig is not an input freshness binds, so the extraction must not depend on
  it. A re-export through an unselected barrel therefore stays unresolved until the barrel is
  selected.
- **Legacy.** Version 1 keeps its resolution in this amendment. Its analysis input identity
  deliberately does not inspect live configuration, so reading `paths` there would add an input the
  freshness seal cannot bind (extended to version 1 by the amendment below). Mixed
  JavaScript/TypeScript graphs and qualified snapshots already applied the complete nearest
  configuration and are unchanged.
- **Freshness.** Version 2 identity already binds the nearest configuration and its `extends`
  chain for every selected TypeScript and JavaScript file, including failed link probes, so an
  edited mapping withdraws the index. The extraction reads the same files through the same
  confined, workspace-link aware system, and only for selected files.
- **Confinement.** Resolution reuses the configured resolver's admission: a mapped target outside
  the analyzed root, or behind a link leaving it, is neither read nor produced. It is refused as
  an unresolved specifier, not as `IMPORT_OUTSIDE_REPOSITORY`, so that an existing configuration
  with an out-of-repository alias keeps indexing. A repository file a mapping reaches from a
  selected file is repository-authored traversal like a relative import: the confinement walk
  follows it, and a relative import or reference of that file leaving the repository is refused
  with `IMPORT_OUTSIDE_REPOSITORY` or `REFERENCE_OUTSIDE_REPOSITORY` as the relative spelling of
  the same chain is. The confinement walk classifies a specifier with the predicate the Program's
  mapping uses (`ts.isExternalModuleNameRelative`): a name beginning with a dot that TypeScript
  does not call relative is mapped and followed, and an absolute specifier is traversal like a
  relative one. Nothing outside the repository is read through an alias.
- **Determinism and cost.** The governing mapping is derived once per directory and per
  configuration in one pass, never across passes. Resolutions use the compiler's own cache, which
  is keyed by importing directory and usage mode, so what depends on the importer (`package.json`
  `imports`, a self-name reference, a `node_modules` lookup) is never shared across directories.
  Only the absence of a mapped candidate is shared, because `paths` and `baseUrl` candidates are
  the same from every directory and the rest is resolved by the historical resolution as well.
  The result therefore does not depend on the order of the roots, and a catch-all `"*"` mapping
  does not make every bare import a confined, uncached resolution. Worker partitioning and the
  preflight Program resolve aliases too, so serial and parallel extraction stay identical, in
  source order as well.
- **Not claimed.** A specifier that stays unresolved is still not reported: an alias with no
  target is silence, not a completeness diagnostic. `package.json` `imports` and `exports`
  entries targeting build output need `outDir`/`rootDir` and remain unresolved in an unbuilt
  checkout; entries targeting sources already resolved. `export ... from` and `import()` produce
  no dependency edge in this graph for relative and aliased specifiers alike. A file loaded
  through an alias but not selected is read; its content is not part of the analysis input
  identity, as for a relative import. For the same reason, a file created at a higher-priority
  target of a `paths` entry that is not selected (a git-ignored `gen/`) changes the resolved edge
  without making the index stale until it is rebuilt.

## Amendment — path mapping in version 1 (2026-10-17)

Status: proposed; awaiting maintainer acceptance with the pull request that implements it.
Refines the Legacy and Freshness bullets of the amendment above.

The previous amendment left version 1 on the historical resolution because its analysis input
identity did not bind the configuration files that resolution reads. A version 1 repository whose
tests import by tsconfig `paths` alias (for example `@/lib/guard`) therefore still indexed no
`imports`, `tested_by` or `covers` edge for those tests, and `change verify` reported an
invariant-constrained symbol as changed without a covering test although a test imports it. Moving
to version 2 is not a repair for that repository: it changes the selected file set (ADR 0028), and
a committed-range verification there reports `analysis_scope_incomplete` for every changed
path because the TypeScript profile sets `negativeEvidenceEligible` to false.

- **Rule.** The mapping of the previous amendment applies in version 1 as well, with the same scope:
  no retained snapshot, no JavaScript root, imports written in a selected file, `paths` and
  `baseUrl` only, and an unmapped specifier resolved as before.
- **Freshness.** The version 1 identity binds the configuration files the mapping reads, the
  nearest tsconfig of each selected file and its `extends` chain, as version 2 does. It binds them
  only while some selected file is governed by `paths` or `baseUrl`. A version 1 repository whose
  configuration declares neither keeps its extraction and its analysis input identity byte-identical,
  so nothing is withdrawn by upgrading. A repository that declares one has a new identity once, and
  its index is stale until it is rebuilt: that rebuild is what adds the alias edges.
- **Not claimed.** Version 1 does not gain live configuration inspection or its diagnostics
  (`SOURCE_CONFIGURATION_*`), and it does not read `module` or `moduleResolution`.
- **Configuration discovery.** While any selected file is governed by a mapping, version 1 also
  binds missing tsconfig probes made by the nearest-configuration search. Creating a closer
  configuration therefore changes its analysis input identity. Without a governing mapping, the
  historical identity remains unchanged as described above.
