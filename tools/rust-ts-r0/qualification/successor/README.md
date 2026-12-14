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
one commit and tree. The 1,386 immutable case objects are checked by Git
identity without opening the case payloads. The separate public Windows
witness capsule and manifest retain their Git identity and SHA-256 checks.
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
locked compiler source separately from the revision stated in provenance.
Review any divergence and the four scope decisions for obligations 49,
12–14, 145 and 166 before considering either profile. No qualification
credit transfers between them.

Reproduction checks all five envelopes byte for byte. There are no active
reader files in the ZIP. The previous refusal remains recorded. Do not feed
a candidate-generated map into an active evaluator. An independent reviewer
must reconcile the changed sources, additional inventory and transport
bindings before an authorized custodian freezes a successor protocol. No host
query, reserved experiment, qualification credit, R0 decision or publication
follows from preparing or reproducing this package. The 240 obligations remain in force.
