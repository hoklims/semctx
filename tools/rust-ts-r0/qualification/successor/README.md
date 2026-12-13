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
identity without opening the case payloads. The additional inventory is
for review of changes outside the original source list. Its presence does
not demonstrate dependency completeness.

The proposed native map changes source hashes only. The Windows proposal
binds that exact native proposal and includes the candidate transport
dependencies. Reproduction checks all five envelopes byte for byte,
including the generator digest. There are no active reader files in the ZIP.

The previous refusal remains recorded. Do not feed a candidate-generated
map into an active evaluator. An independent reviewer must reconcile the
changed sources, additional inventory and transport bindings before an
authorized custodian freezes a successor protocol. No host query, reserved
experiment, qualification credit, R0 decision or publication follows from
preparing or reproducing this package. The 240 obligations remain in force.
