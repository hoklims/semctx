# Proposed qualification source update

Use a full Git checkout containing the [corrected reader epoch](../../../../docs/research/rust-ts-r0/evidence/typed-admission-20261023/README.md)
and Python 3.11 or later. Run from the repository root with an exact committed
revision. The destination must be a new local ZIP outside the repository.

```powershell
$head = git rev-parse HEAD
$dest = Join-Path $env:TEMP "semctx-protocol-$head.zip"
$tool = "tools/rust-ts-r0/qualification/successor"
python -B "$tool/test_propose_protocol.py" -v
python -B "$tool/propose_protocol.py" --repo . --head $head --output $dest
python -B "$tool/propose_protocol.py" --repo . --head $head --verify $dest
```

The generator verifies both published archives and their common native
source map. It compares all 139 original Git sources and binds the changes to
one commit and tree. The historical count remains 1,386 immutable cases.
A separate check compares every path, mode, object type and Git object ID
in the parent case tree, including two public Windows witnesses and two
other entries, for a total of 1,390 identities. This check reads metadata
only. The public Windows witness capsule and manifest separately retain
their existing byte and SHA-256 checks.
The running generator must match its exact Git blob, including line endings.
A modified copy or CRLF conversion of committed LF bytes fails before packaging.
The receipt takes its generator digest from Git.

## Inputs for review

The historical map in `native.proposed.json` changes source hashes only.
The separate `review_closure` in the same envelope binds SHA-256 identities
for the original sources and all current public inputs listed in
`additional.proposed.json`. This includes the full tools, Rust, package,
application, plugin, workflow, example, benchmark and build trees, top-level
files, ADRs and selected public research inputs. There is no extension filter.
The additional document retains additions, removals, before and after Git
identities, modes, sizes and candidate digests. The native envelope pins
that entire document. The receipt repeats the digest of the common source map.
The generator compares each selected public research digest with its exact
Git bytes. This includes the research README and both JSON inputs used by
the public symbols oracle, `consumer-contracts.json` and
`symbolsparallel-inputs.json`. The tests inspect literal repository paths
in the public closure scripts. No discovered path grants permission to read it.

In `sources.proposed.json`, `changed` and `historical_review_required_for`
cover the 139-source historical comparison. The `review_required_for` map
covers every addition, modification and removal in the declared public trees,
including verifier fixtures, runtime inputs, Windows tooling and build files.
Each entry records the Git identities before and after the change, the new
content digest if present and membership in the proposed transport sources.
The native, Windows and receipt envelopes bind the digest of this map.
Before freezing a successor, review the entire delta and enforce the combined
map of dependencies. The inherited 139-source list alone is incomplete.

The Windows proposal pins the exact native proposal and the common map.
It also records the qualification scripts, shared runtime, gates, Windows
lifecycle and public tooling separately from the four historical bindings.
The tests compare direct Rust modules, literal includes and local imports
against the proposed inventory. These checks cover known static reference
forms. Generated inputs, computed imports, external toolchains, dependency
installation and runtime consumption still require independent review.

The historical comparison uses the 5.9.3 SDK descriptor under
`tools/rust-ts-r0`. The [TS7 experiment](../../../../docs/research/rust-ts-r0/contract-ts7.md)
has its own compiler, lockfile and 7.1.0-dev SDK descriptor under
`tools/rust-ts-r0-ts7-experimental`. The lineage record shows the actual
locked compiler source separately from the repository and revision stated
in provenance. The two sources are not interchangeable. The SDK 5.9.3
profile locks the Hoklims fork. Its historical provenance still identifies
the upstream parent. Treat that document as the original SDK and parent
record. The compiler source for this build comes from Cargo and the separate
fork declaration. The TS7 experiment and its five oracle crates lock the
upstream source.

The proposal records the manifests, locks and four Git package names for
all seven compiler consumers. It rejects patch and replacement tables,
unexpected compiler repositories or revisions and additional Git sources,
including undeclared packages at the same revision. The check concerns
the tracked manifests and lockfiles. It provides no assurance about
external Cargo settings or binaries built elsewhere.

[The proposed fork declaration](compiler-fork.json) binds the two repository
URLs and revisions, the direct parent relationship and two scanner file
changes for independent inspection. Only a terminal `.git` is optional in
the repository comparison. The generator verifies the lock, historical
provenance, declaration digest and local compiler identity constants.
It does not fetch upstream sources or independently establish the external
Git relationship. Before any qualification decision, verify the external
commit parent, changed files, exact diff and compiler behavior independently.
Review the four scope decisions for obligations 49,
12–14, 145 and 166 before considering either profile. No qualification
credit transfers between them.

Reproduction checks all five envelopes byte for byte. There are no active
reader files in the ZIP. The previous refusal remains recorded. Do not feed
a candidate-generated map into an active evaluator. An independent reviewer
must reconcile the changed sources, additional inventory and transport
bindings before an authorized custodian freezes a successor protocol. No host
query, reserved experiment, qualification credit, R0 decision or publication
follows from preparing or reproducing this package. The 240 obligations remain in force.

## Rollback

Discard the proposed ZIP and retain the prior proposal and refusal. To
reproduce an earlier package, use its exact commit and matching generator.
No active reader, baseline, case or qualification decision changes.
