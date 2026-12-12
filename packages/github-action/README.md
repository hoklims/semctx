# Semctx GitHub Action

The report step hands a qualified CLI rejection (exit 3) to the adapter only after
this invocation produced a valid rejected report. The adapter emits annotations,
summary and outputs, then enforces qualified refusal even with `fail-on: none`.
Operational failures remain failures. Qualified staged/range verification requires Git >= 2.41.

Run `semctx verify diff` on a pull request: map the diff to affected symbols, exported
contracts, declared invariants and relevant tests, and gate the PR on a **PASS / WARN / BLOCK**
verdict. `WARN` never fails the check by default; `BLOCK` does. **No PR comments, no secrets, no
write token, read-only.**

A release tag downloads the verified native archive for Linux x64 or arm64, macOS
Apple Silicon or Windows x64. If it cannot be verified, the Action fails before analysis.
The Rust CLI runs the analysis and writes the stable JSON report (ADR 0008).
The Node adapter (`src/adapter.mjs`) reads that report to emit GitHub annotations, a job
summary and action outputs, then applies the exit policy.

## Usage

```yaml
name: Semctx
on:
  pull_request:
    types: [opened, synchronize, reopened]
permissions:
  contents: read
jobs:
  semctx:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
        with:
          fetch-depth: 0            # merge-base with the base must be available locally
      - uses: hoklims/semctx/packages/github-action@v0.5.3
        with:
          base: ${{ github.event.pull_request.base.sha }}
          head: ${{ github.sha }}
          fail-on: block
```

`hoklims/semctx` is the repository that hosts this action, pinned here at `v0.5.3`. Tagged releases download the SHA-256-verified prebuilt native bundle for the runner OS/arch; untagged branch references fall back to building from source.

## Inputs

| input | default | description |
| --- | --- | --- |
| `base` | — (required) | base ref to compare against (usually the PR base SHA) |
| `head` | `HEAD` | head ref to analyse |
| `fail-on` | `block` | fail the job on `block`, `warn`, or `none` |
| `working-directory` | `.` | repository directory to analyse; must stay inside the job workspace |
| `config-path` | `""` | optional `config.json` to use instead of the generated default |
| `report-path` | `.semctx/reports/verify.json` | where the JSON report is written (in `working-directory`) |
| `require-qualified` | `false` | require admitted `public-monorepo-static-v1` evidence from trusted workflow policy |
| `upload-report` | `false` | upload the JSON report as a workflow artifact |

For qualified analysis, report output must remain under `.semctx/reports` or outside the analysed
repository. A custom output that could create or replace a retained repository input is
refused before publication; the adapter still receives valid qualified-refusal reports.
The default reserved report directory is also created safely for ordinary v1 analysis.
Its writer checks repository ancestors before creating missing parents and replaces the
report atomically. Custom ordinary outputs keep their existing parent-directory policy.
Set `require-qualified: true` in a trusted workflow when qualification is mandatory.
A repository-controlled configuration file alone cannot enforce that expectation: a
downgrade to ordinary mode produces no admission. With this input, a missing matching
admission causes an Action policy BLOCK and exit 1 even with `fail-on: none`; the producer
report stays unchanged. The input accepts only `true` or `false`. Ordinary default use
remains available, and an actual qualified rejection always blocks independently.

## Outputs

| output | description |
| --- | --- |
| `verdict` | `PASS` \| `WARN` \| `BLOCK` |
| `block-count` | number of blocking findings |
| `warn-count` | number of warning findings |
| `changed-symbol-count` | number of changed symbols |
| `recommended-test-count` | number of recommended tests |
| `report-path` | path to the written JSON report |

## What it produces

- **GitHub annotations** on the changed lines (`error` for BLOCK findings, `warning` for WARN).
- A **job summary** (verdict, findings table, recommended tests).
- The **JSON report** (stable `schemaVersion`), optionally uploaded as an artifact.
- Action **outputs** for downstream steps.

It does **not** comment on the PR. If you want a comment, add your own step that reads the
outputs — the action stays read-only by default.

## Security

- Requires only `permissions: contents: read`.
- Never uses `pull_request_target`; the standard `pull_request` trigger runs against the PR head
  checkout with a read-only token.
- No secret is required. No PR content is executed as an ad-hoc shell command; the action runs a
  fixed set of `semctx` commands via argv arrays.
- Every `bun` step runs from the action's own checkout and receives your repository as an absolute
  `--root`, so a pull request's `bunfig.toml` `preload` scripts and `.env` are never loaded.
- The Bun toolchain is pinned in `action.yml`.

## How it works

1. A version tag selects the matching platform archive, verifies SHA-256, extracts
   with the system tar and checks the CLI version.
2. Only source references provision Bun and Rust and build in the Action checkout.
3. A `node` step resolves `working-directory` to an absolute path; then, from the action checkout,
   `semctx init` + `semctx index --root <that path>` and `verify diff --root <that path> --base …
   --head … --format json --output <report> --fail-on none`. A valid report is written without
   failing on its verdict; invalid inputs and execution errors still fail the CLI step.
4. `src/adapter.mjs` reads the report, emits annotations + summary, sets outputs, and exits
   non-zero according to `fail-on`. The adapter is the single job-exit-code authority.

The adapter validates the complete canonical report before emitting annotations, summaries or
outputs. Its exit codes are:

| Code | Meaning |
| --- | --- |
| `0` | A valid report is allowed by `fail-on` (`block`, `warn` or `none`). |
| `1` | A valid report reaches the configured failure threshold. |
| `2` | The report is unreadable or invalid, its verdict is unusable, or `fail-on` is unknown. |

The standalone CLI uses `3` when a valid verification report reaches its failure threshold.
The Action deliberately uses `1` for that job failure; invalid reports still fail with `2`,
including when `fail-on: none` is selected.
