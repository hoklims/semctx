# Rust product qualification

This internal Rust harness runs the supplied native CLI and MCP binaries outside the source
checkout using disposable Git fixtures. Build the candidate distribution with the gate plan
before running qualification.

```sh
cargo test --locked --manifest-path tools/qualification/Cargo.toml
bun scripts/build-native-product.ts /absolute/native-artifacts/ubuntu-latest --plan /absolute/plan.json
cargo run --locked --manifest-path tools/qualification/Cargo.toml -- \
  --cli /absolute/native-artifacts/ubuntu-latest/bin/semctx \
  --mcp /absolute/native-artifacts/ubuntu-latest/bin/semctx-mcp \
  --runtime native --out /absolute/new-output \
  --plan /absolute/plan.json --os ubuntu-latest
cargo run --locked --manifest-path tools/qualification/Cargo.toml -- verify \
  --reports /absolute/downloaded-reports --plan /absolute/plan.json \
  --runtime native --native-artifacts /absolute/downloaded-native-artifacts
```

`--out` must not exist. A complete JSON report is printed to stdout and saved as
`report.json`; raw observations are retained with SHA-256 digests under `raw/`.
`--plan` binds the report to the gate plan's 64-character `plan_id`. `--os` is the
CI lane label (`ubuntu-latest` or `windows-latest`). The verifier requires
exactly one report and one native distribution per lane. Other platforms are rejected. It uses each lane's `artifact-manifest.json` under
`--native-artifacts` to locate the CLI and MCP and compare their hashes and accompanying
files with the report. It re-evaluates raw observations and rejects missing or duplicate
cases and OS lanes, wrong plans, modified bytes and malformed JSON.

The frozen cases exercise setup/index, a benign comment, a required exported-interface
field addition, missing-index and invalid-config refusals, drift and documented repair,
explicit Python partial coverage, real stdio initialize/tools/status/inspect, and an
external CLI rebuild observed by the **same** connected MCP process. Drift invalidates
recorded semantic evidence first: the exact expected result is `UNSEALED` with
`EVIDENCE_BASELINE_STALE` and `semctx index --record`, rather than an assumed `STALE`.

The runtime is `native`. The report records both binary identities and their artifact
inventory before execution and checks for byte drift afterward.
Each CLI/Git process and MCP request is bounded to 60 seconds; output is limited to 8 MiB.
Children receive an environment allowlist, never caller tokens or user configuration
roots. Fixtures are deleted by RAII after their observations have been persisted.

`qualified` applies only to this CLI/direct-MCP case inventory on the observed lane.
Host activation is always `not_observed`: this harness does not launch installed Codex,
Claude, paid models, live hooks or user workspaces. Background/hook qualification and
semantic precision require separate gates. A correct refusal is recorded separately
from useful success, and any unexpected result or missing obligation fails the report.

SHA-256 detects changed bytes; it is not an execution signature or an isolation boundary
against arbitrary candidate code. The workflow's accepted policy, checkout identity and
artifact-download provenance remain part of aggregate admission.
