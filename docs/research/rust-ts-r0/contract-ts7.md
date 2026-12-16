# T00 — TS7 reference contract

Status: partially specified research contract, owner decisions of 2026-10-23,
2026-10-24 and 2026-10-26. On 2026-12-14 Guillaume delegated the choice
of the four experimental scopes below. Retain the captured-input boundary
for 49, ES2015 controls for 12–14, the recovery and diagnostic pair for
145 and structural relations for 166. All 240 obligations remain in scope.
This decision leaves the original cases, expected results and receipts intact.
It supplies neither an independent protocol freeze nor qualification credit.
This contract applies to the T00 experiment only. It does not migrate the delivered
profiles in accepted ADRs [0034](../../adr/0034-javascript-static-esm.md) and
[0035](../../adr/0035-qualified-static-analysis-admission.md), grant admission,
or declare `READY_TS_NATIVE`.

## Reference and evidence

The owner selected `ts_goport` as the compiler reference instead of TypeScript
5.9.3. Its identities are separate:

| Identity | Pin |
| --- | --- |
| Compiler runtime version | `7.1.0-dev` |
| Rust repository | `https://github.com/pingdotgg/ts-rust` |
| Rust source revision | `780dc512d64f40afebffa6a7028207649fb7ed1c` |
| Crate requirement | `=7.0.0-dev` |
| Build toolchain | Rust/Cargo `1.95.0` |
| Upstream declared by the Rust source | `microsoft/TypeScript@fed0bf24149fb1ed36039212648bafdafc1ea10e`, `tsc/` |

The last row records the port's declaration, not an independent comparison with
the Go implementation. `GOPORT_BUILD_VERSION` must be absent when building the
reference; the executed compiler must report the pinned runtime version.

The owner selected the pinned port's **115 declaration libraries** as the T00
SDK to qualify. In the integrated checkout, use the
[TS7 descriptor](../../../tools/rust-ts-r0-ts7-experimental/sdk/sdk-input.json).
It captures the exact UTF-8 bytes from `crates/ts_goport/libs` at the Rust
revision above. The canonical
[library manifest](../../../tools/rust-ts-r0-ts7-experimental/sdk/library-manifest.json)
has SHA256
`b1fa7b60aa83d187453b26c0b56a096875a47e61977954aba7deba16161fd7ad`,
identical to the oracle SDK manifest. The
[TS7 provenance](../../../tools/rust-ts-r0-ts7-experimental/provenance.json)
records the descriptor hash, source revision, sizes and notices. This SDK has
no npm archive identity.
Compiler and SDK identities remain separate. Inventory validation does not
establish that every library was consumed or that an obligation is qualified.

The original T00 checkout at `2300fffacbb6b28ae4cb4c420f2c56adadca3c9b`
used `tools/rust-ts-r0/sdk/sdk-input.json` for TS7. Integration moved the
three files linked above without changing their bytes. The old path now
holds the [TS5 descriptor](../../../tools/rust-ts-r0/sdk/sdk-input.json)
with 100 libraries. Keep the original paths in historical receipts.

The [dialect oracle](oracle-ts7.json) executes the pinned upstream `tsgo` CLI separately from the
Semctx producer, with explicit inputs and SDK, snapshots disabled and network
unavailable during campaigns. Source, lockfile, binary, SDK inventory and raw
outputs require size/SHA256 manifests. Build with `--locked --offline --release
-p ts_goport --no-default-features --features noembed --bin tsgo -j 4`, in a
session-specific `CARGO_TARGET_DIR`. Set `GOPORT_LIB_PARSE_SNAPSHOT=0` and
`GOPORT_LIB_SNAPSHOT=0` for execution.

The compiler was built and ten configurations executed on macOS arm64 and Linux
aarch64 with network access denied during execution. The oracle uses 115 libraries
from its own pinned upstream, with identical bytes on both platforms. The producer
now captures those same library bytes; the oracle record describes its earlier
execution and is not a fresh producer qualification. The manifest pins both binaries, the complete
source/SDK manifests and exact raw observations. These are successful builds,
not a claim of bit-identical repeated builds. `--showConfig` is excluded as a
diagnostic oracle because it silently omits invalid options in these controls.

This is independence from Semctx's implementation, not a second implementation
of the compiler. It can establish version and compiler option diagnostics; it
cannot by itself provide Semctx graphs, ownership, scope or admission. Those
obligations still need independent consumer expectations and their actual owning
boundaries. The historical `suite_oracle.mjs` executes TS5.9.3 APIs and remains a
historical oracle; changing its version guard or relabeling its outputs is invalid.

## Configuration and TS5 degradation

The owner decision of 2026-10-23 identifies TS5 from the explicitly supplied SDK,
never from project source syntax or dependency declarations. The historical
version `5.9.3` and archive SHA256 pair identifies `typescript` in the
[TS5 provenance](../../../tools/rust-ts-r0/provenance.json). Descriptor
recognition does not authenticate the library payload.
For other stable TS5 releases, the captured `package.json` immediately above
`sdk_directory` must name `typescript` and match the descriptor's version.
An optional package manifest must also agree for the historical descriptor.
Ambiguous, malformed, foreign or contradictory TS5 identities are refused before
analysis with `SDK_IDENTITY_UNRECOGNIZED` or `SDK_IDENTITY_INCONSISTENT`; no SDK
fallback is permitted. Mixed TS5 archive and TS7 provenance metadata are rejected
with `SDK_IDENTITY_INCONSISTENT`. Native descriptors must match the pinned TS7
revision and library manifest; mismatches remain `foreign SDK descriptor`. TS5
identity declarations do not authenticate library payloads and report
`inventoryValidated: false`; native TS7 analysis validates the complete inventory.

The public request, `--batch` and `verify working-tree` commands emit one JSON
line on stderr before analysis: `code: "TS5_DEGRADED_ANALYSIS"`,
`severity: "warning"`, and the exact message:

> Projet TypeScript 5 analysé avec ts_goport 7.1.0-dev ; compatibilité TS5 non garantie et admission qualifiée indisponible

Diagnostic analysis, existing source diagnostics and extracted facts remain
available. Batch coverage cannot supply eligible negative evidence for TS5.
Qualified verification rejects TS5 with `analysisAdmission.status: "rejected"`,
reason `TS5_DEGRADED_ANALYSIS`, `verdict: "BLOCK"` and exit 3, including with
`--fail-on none`. The diagnostic observation remains in `selected_analysis`;
`indexed_extraction_received: false` records that this rejection does not consume
or certify the submitted index. An unsupported analysis option still produces an error/exit 1 after the warning,
with no admission. The pinned native TS7 identity emits no TS5 warning; its
complete SDK inventory is validated before analysis, followed by the existing
admission checks. The two descriptor forms retain
their actual metadata in the logical input identity, without inventing TS7
provenance for TS5.
This behavior contract grants no qualification credit to the 240 obligations.

The [lot 4 findings](qualification/lots-20261023/lot4/findings.json) distinguish
parser behavior from Semctx policy on the previous candidate. Fresh independent
TS7 `--noEmit` compilation now supplies complete expected compiler messages in
`oracle-ts7.json`. The ten identical-input runs have byte-identical stdout/stderr
and exit codes on macOS arm64 and Linux aarch64:

| Configuration | TS7 reference distinction from TS5.9.3 |
| --- | --- |
| Invalid `target`, code 6046 | Allowed-value diagnostic omits `es5`, adds `es2025` and `es2026`. |
| Invalid `module`, code 6046 | Allowed-value diagnostic omits `none`, `amd`, `system` and `umd`. |
| `target: es5` | Parser acceptance does not imply compiler support: compilation exits 2 with TS5108, `Option 'target=ES5' has been removed. Please remove it from your configuration.` |
| `module: none` | Compilation exits 2 with the full module TS6046 diagnostic. |
| `module: amd/system/umd` | Parser acceptance does not imply compiler support: compilation exits 2 with TS5095 and TS5108. Semctx's retained-profile rejection is separate. |
| `target: es2025/es2026` | Compilation of each simple control exits 0 with the oracle's TS7 libraries; no producer qualification follows from this oracle control. |

The approved diagnostic mode supplies no TS5-compatible emission promise or
permission to accept incompatible qualified module settings. Preserve explicit
Semctx configuration refusals and distinguish them from compiler code 6046.

## Owner scope decisions of 2026-10-24

The two experimental scope changes proposed by Sébastien are retained
under the 2026-12-14 delegation. A local qualification result under this
scope cannot authorize delivery.

For obligation **49**, API checkpoints **49:2, 49:4 and 49:5**, which require
invocation without a captured snapshot or source path, are outside the Rust
producer’s scope. Its stdin boundary supplies source text and a captured snapshot.
This explicit boundary limitation does not qualify the remaining in-scope
properties. The obligation stays in the 240-row denominator; excluding these
three checkpoints grants no PASS by itself. Historical inventories remain unchanged.

For obligations **12–14**, the contract covers targets supported by the pinned
TS7 compiler. The historical **J04/J05 ES5 witnesses are explicitly replaced by
the ES2015 variants** prepared by emit-helpers: enabled/disabled helper imports,
inherited and leaf-overridden options, native-target control and manual-import
controls. Qualification requires fresh activation and control comparisons against
the independent TS7 API oracle on the frozen candidate on both platforms.
**ARB-003 and `__generator` retain zero credit.** No ES5 compatibility promise is made.

The 2026-10-24 campaign left **145** (`yield`) and **166** (structural digest)
unqualified pending separate owner decisions. That historical result is unchanged;
the 2026-10-26 decisions for 145 and 166 below require fresh candidate-bound
evidence.

The resumed wave-2 delivery includes only the committed semantic tranche **52**
in addition to the previously prepared **61/97/102**. Other committed preparatory
contract matrices are not activated for promotion. Their obligations retain
baseline witnesses and remain unqualified until a separately delivered closure.
Uncommitted live-fs, extraction and semantic continuation work is excluded.

## Owner scope decision of 2026-10-26 — obligation 145

Retain Sébastien’s **option A** for obligation **145** under the 2026-12-14
delegation. An experimental local qualification does not authorize delivery.

The visitor witness is an immediate file-scope `YieldExpression` in the recovered
TS7 AST for `const value = yield 1;`. The independent AST oracle must observe the
file-scope node and its immediate evaluation classification, while the separate
pinned TS7 compiler invocation must report **TS1163**. The valid control is
`function* deferred() { yield 1; }`: its yield is deferred, its declaration does
not execute on load, and the compiler accepts this control without diagnostics.
**The contract does not promise that TS7 accepts the immediate-yield program.**
Recovery evidence is evidence of the visitor predicate only, not successful
compilation or qualified analysis admission. All other executable, deferred and
recursive-expression properties of 145 remain cumulative and require their
activation/control comparisons on the frozen candidate on both platforms.
The historical TS5 consumer inventory remains provenance; this decision supersedes
its requirement for an accepted file-scope yield specimen for the TS7 experiment.

## Owner scope decision of 2026-10-26 — obligation 166

Retain Sébastien’s **option A** for obligation **166** under the 2026-12-14
delegation. The same experimental qualification and delivery limits as for
145 apply.

Only equality/difference relations of structural digests are contractual for the
pinned TS7 reference. The independent oracle derives structural sequences from
TS7 child nodes and tokens; the producer computes its own statement digests.
Qualification compares the relation between the two producer digests with the
relation between the independently derived oracle sequences. **No byte identity
with historical TS5 digests is promised or qualified.**

The prepared twelve pairs cover operator, heritage-keyword, declaration-flag,
raw-template and private-identifier changes; an identical private-identifier
control; whitespace, comments, array/call/member commas and final-semicolon
controls. The existing three cumulative properties remain required. All twelve
pairs must execute, with the activating differences and equality controls, on
the frozen candidate on macOS arm64 and Linux aarch64. Missing or malformed
digests, missing pairs and relation mismatches remain non-qualification.
This is a structural observation of parsed statements, not compilation acceptance
or qualified analysis admission. The historical TS5 consumer inventory remains
provenance; its byte-compatibility proof gap does not constrain this TS7 relational
scope or provide qualification credit by itself.

## Obligation 229 — P2 acquisition

The owner selected confined acquisition, no Bun or foreign-SDK fallback, an
explicit complete SDK and an aggregate **67,108,864-byte** capture limit.
These are requirements, not automatic qualification credit.

The historical `baseline_analyzer_identity` primitive identifies the TS5.9.3
package and its 100 standard libraries; it neither executes nor identifies the
TS7 compiler. Its acquisition failures are reported in stdout JSON as
`identity_success: false` with `error`, while the observation process exits 0.
It does not execute the compiler. Malformed/missing request fields fail earlier
with stderr JSON and exit 1. The following source-observed diagnostics are not a
fresh qualification of the primitive:

| Restriction or failure | Native diagnostic | Emission point |
| --- | --- | --- |
| Read path, traversed directory or enumerated symlink escapes its root | `LEGACY_IDENTITY_OUTSIDE_ROOT:<relative>` | After canonicalization, before opening the target or enumerating its directory. Implementation acquisition uses the repository root; SDK acquisition uses the explicit SDK root, which may be outside the repository. Every symlink encountered in package, recursive source or SDK-library enumeration is checked, including otherwise ignored entries. |
| Enumerated symlink or explicitly read file is dangling or cyclic | `LEGACY_IDENTITY_READ_FAILED:<relative>:<OS error>` | Canonicalization fails closed; no identity is returned. |
| Traversed directory unavailable, including a dangling or cyclic directory link | `LEGACY_IDENTITY_DIRECTORY_READ_FAILED:<relative>:<OS error>` | Directory canonicalization or enumeration fails; no identity is returned. |
| SDK root missing | `LEGACY_IDENTITY_SDK_UNAVAILABLE:<OS error>` | SDK root canonicalization, after implementation capture. |
| SDK package missing | `LEGACY_IDENTITY_READ_FAILED:package.json:<OS error>` | Explicit SDK read; no fallback. |
| SDK entry missing | `LEGACY_IDENTITY_READ_FAILED:lib/typescript.js:<OS error>` | Explicit entry read; no fallback. |
| SDK package malformed | `LEGACY_IDENTITY_SDK_INVALID:<serde error>` | Package decoding. |
| SDK package name/version mismatch | `LEGACY_IDENTITY_SDK_VERSION_MISMATCH` | Before library enumeration; current predicate requires `typescript` / `5.9.3`. |
| Standard library missing or extra | `LEGACY_IDENTITY_SDK_INVENTORY_MISMATCH:missing=<JSON array>;extra=<JSON array>` | Before entry/library reads, comparing sorted `lib*.d.ts` names with the historical published SDK manifest. Compiler API declarations such as `typescript.d.ts` are outside that inventory. |
| SDK not specified | `PRIMITIVE_INVALID_REQUEST:missing field ` followed by backtick-delimited `compiler_package_root` | Request decoding, stderr/exit 1. |
| Aggregate capture exceeds 64 MiB | `LEGACY_IDENTITY_CAPTURE_LIMIT` | Read limited to remaining bytes plus one, before recording that read or returning identity. |

Source inspection shows that the capture count includes implementation, package, entry and library bytes;
package bytes reused in the manifest are not counted twice. OS and serde suffixes
are environment-dependent; campaigns retain their exact native bytes.

Internal symlinks remain accepted: explicitly read files and traversed directory
paths resolve within their acquisition root. Symlinks encountered by recursive
source or package discovery remain excluded from the captured file set and are
not traversed, preserving the existing identity; an internal directory alias or
cycle therefore adds no bytes. SDK library aliases are read within the SDK root.
This is the acquisition scope, not a scan of every repository path or a guarantee
against concurrent filesystem mutation.

`native_identity_confinement` exercises recursive and explicit escapes, internal
aliases and unresolvable links. `native_development_flow::legacy_identity_flow`
exercises an explicit SDK without Bun, missing/invalid/omitted SDKs with a valid
installed alternative, and aggregate captures of exactly 67,108,864 bytes
(accepted) and 67,108,865 bytes (refused). These regression tests do not qualify
obligation 229 or execute the compiler.

The TS7 analysis and extraction-worker paths validate their captured SDK before
compiler execution: exact
version, source revision and manifest identity, then the complete 115-file set
and each file's byte length/SHA256. Its stable errors are
`SDK_LIBRARY_MISSING:<name>`, `SDK_LIBRARY_UNEXPECTED:<name>` and
`SDK_LIBRARY_CONTENT_MISMATCH:<name>`. The first missing name is reported before
extras, in sorted order. These errors abort analysis; no capability is emitted.
Analyzed capabilities distinguish the executed compiler's version/revision from
the validated SDK's version/revision/library manifest. Logical input and SDK
identities use v3 domains for this changed descriptor; historical v2 verification
expectations remain historical and must not be reused as TS7 evidence.

Historical TS5 acquisition observes payload digests
without authenticating their bytes against the archive. Its inventory check does
not change that scope. TS7 payload validation and TS5 identity acquisition are
different boundaries; neither grants qualification of obligation 229 by itself.
The targeted `--observe-system` and `--observe-configured-resolution` primitives
retain partial SDK fixtures and are outside this complete-inventory guarantee.

## Native TS7 identity acquisition

`native_analyzer_identity` takes explicit `repository_root` and
`compiler_package_root` paths and preserves the P2 confinement and aggregate
67,108,864-byte limit above. Historical TS5 acquisition remains separately routed
through `baseline_analyzer_identity`. A native
package is a local composition, not an npm package: its `package.json` declares
`name: "ts_goport"`, `version: "7.1.0-dev"` and
`sourceRevision: "780dc512d64f40afebffa6a7028207649fb7ed1c"`; `lib/tsgo` is the
native entry, adjacent to the complete 115 `lib*.d.ts` names. Missing, extra or
foreign inventory names refuse; there is no SDK or Bun fallback.

The adopted implementation input domain retains the six fixed baseline inputs,
package manifests and recursive `.ts`/`.js`/`.mjs` source selection, excluding the
generated analyzer identity. Native identity schema 2 hashes those files and
`compiler: {version, sourceRevision, digest}`. The compiler digest hashes
`{entry, libraries}`: the entry's byte SHA256 and UTF-16-sorted library
`{path, digest}` pairs, including `../package.json`. Package bytes count once.
The identity digest hashes compact JSON in the stated field order, before adding
its `digest` field; absolute paths do not enter it.

Acquisition observes payload bytes and reports `compiler_executed: false` and
`sdk_payload_authenticated: false`; a changed library or entry receives a changed
identity rather than a claim of authenticity. A qualification witness must
independently bind its positive package to the pinned TS7 binary and SDK bytes,
execute that native entry with its adjacent default libraries, and compare a
live independently computed manifest. Native acquisition errors use the
`NATIVE_IDENTITY_` prefix with the historical P2 failure categories, except the
retained `Noncanonical CRLF analyzer input:` diagnostic. Malformed or omitted
request fields still use `PRIMITIVE_INVALID_REQUEST`. These acquisitions
are neither analysis admission nor compiler execution evidence.

## Requalification

All 240 obligations require fresh evidence on the integrated candidate. The 209
historical finite TS5 qualifications remain historical; none transfers to TS7.
The `obligationImpact` references in `oracle-ts7.json` identify the exhaustive
240-row static census at `7fac99a9`, its 16 disjoint groups, API/source dependencies,
prior evidence and remaining proof gaps. Every row has a reason and an evidence
reference; wrappers 232–238 lack structured source/API locations in that snapshot.
That census predates these oracle executions and is not a campaign result.
Compiler-dependent AST, types, resolution, diagnostics and emission change the
oracle. Filesystem, worker, identity, receipt and admission obligations also need
fresh candidate-bound evidence even where their intended invariant is unchanged.

Obligations 23/26/27 and 223–228 require fresh complete 6046 expectations; 168
requires actual nonempty analyzed capability subjects and compiler identity.
Obligations 4/235 retain their public composition gap. Obligations 198/204/209
retain their unexercised branches; 220/229 need the explicit acquisition boundary.
Refusal admission and post-emission receipt revalidation remain necessary for
0/1/2/3/232–234/236–238. A version decision closes none of these proof gaps.

For finite JSX runtime comparisons, the API oracle retains raw authored ranges
and separately exposes the native transformer location. At the pinned revision,
`JSXTransformer::trivia_skipped_location` skips leading trivia before assigning
the factory call location (`jsxtransforms/jsx.rs`, lines 383–389, 415–436,
1073 and 1107). Compare synthesized calls to this independently observed location;
do not relabel it as the raw authored range. This is an owning-operation comparison,
not AST coordinate-shape equivalence. The 2026-10-24 owner decision above replaces
J04/J05 ES5 witnesses with the tested ES2015 variants for obligations 12–14
under the 2026-12-14 delegation. Neither ARB-003 nor `__generator` receives credit.

The runtime API oracle uses upstream `noembed`: its real executable directory
must contain the pinned 115 libraries, in addition to the explicit `sdk_directory`
request. Before its default-profile `cargo test`, provision those same libraries
in both `$CARGO_TARGET_DIR/debug/` and `$CARGO_TARGET_DIR/debug/deps/`
(the CLI and unit-test executable directories). Cargo does not copy these inputs;
a fresh target without this SDK setup is not a supported test invocation. Then run
`cargo test --manifest-path tools/t00-ts7-oracle-emit-helpers/Cargo.toml --locked --offline -j 2`.

Every obligation stays `not_qualified` until all its cumulative properties and
negative controls pass on macOS arm64 and Linux aarch64 against the new reference.
ARB-002/003/004 remain separate, with zero credit. This finite two-platform result
would not establish terminal R0 or native Windows qualification.
