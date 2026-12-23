import { describe, expect, test } from "bun:test";
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { isDeepStrictEqual } from "node:util";

type Step = {
  name?: string;
  uses?: string;
  run?: string;
  if?: string;
  shell?: string;
  "continue-on-error"?: boolean;
  "working-directory"?: string;
  with?: Record<string, unknown>;
  env?: Record<string, string>;
};
type Job = {
  "runs-on"?: string;
  needs?: string | string[];
  if?: string;
  "continue-on-error"?: boolean;
  "timeout-minutes"?: number | string;
  steps?: Step[];
  strategy?: { "fail-fast"?: boolean; matrix?: Record<string, unknown> | string };
  env?: Record<string, string>;
  defaults?: { run?: { shell?: string } };
  outputs?: Record<string, string>;
  permissions?: Record<string, string>;
  uses?: string;
};
type Workflow = { jobs: Record<string, Job> };

const source = readFileSync(join(import.meta.dir, "../../.github/workflows/ci.yml"), "utf8");

const REQUIRED_JOBS = [
  "classify",
  "contract",
  "rust-app",
  "rust-crates",
  "native-qualify",
  "bun-tests",
  "bun-runtime",
  "tools-core",
  "tools-r0",
  "tools-ts7-producer",
  "tools-ts7-oracles",
  "native-preview",
];

const CROSS_OS_JOBS = [
  "rust-app",
  "rust-crates",
  "native-qualify",
  "bun-tests",
  "bun-runtime",
  "tools-core",
  "tools-r0",
  "tools-ts7-producer",
  "tools-ts7-oracles",
];

const commands = (job: Job): string =>
  (job.steps ?? [])
    .map((step) =>
      (step.run ?? "")
        .split("\n")
        .filter((line) => !line.trimStart().startsWith("#"))
        .join("\n"),
    )
    .join("\n");

function wiringProblems(text: string): string[] {
  const { jobs } = Bun.YAML.parse(text) as Workflow;
  const problems: string[] = [];

  for (const name of [...REQUIRED_JOBS, "semctx-required"]) {
    const job = jobs[name];
    if (!job) {
      problems.push(`missing job: ${name}`);
      continue;
    }
    if (job["continue-on-error"] || job.steps?.some((step) => step["continue-on-error"])) {
      problems.push(`${name}: continue-on-error is forbidden`);
    }
    if (Object.values(job.env ?? {}).some((value) => String(value).includes("runner."))) {
      problems.push(`${name}: runner context is not valid in job-level env`);
    }
    if (commands(job).includes("--no-run")) {
      problems.push(`${name}: compile-only --no-run cannot substitute for test execution`);
    }
    if (commands(job).includes("run_windows_milestone.py")) {
      problems.push("PR CI must not invoke the T00 Windows milestone");
    }
  }

  for (const name of CROSS_OS_JOBS) {
    const job = jobs[name];
    if (!job) continue;
    if (job.defaults?.run?.shell !== "bash") {
      problems.push(`${name}: default shell must be bash on every OS`);
    }
    if (job.strategy?.["fail-fast"] !== false) {
      problems.push(`${name}: strategy.fail-fast must be false`);
    }
  }

  const classify = jobs.classify ?? {};
  const contract = jobs.contract ?? {};
  if (classify.if !== undefined || contract.if !== undefined) {
    problems.push("classify and contract must run unconditionally");
  }

  const rustApp = jobs["rust-app"] ?? {};
  const rustCrates = jobs["rust-crates"] ?? {};
  const nativeQualify = jobs["native-qualify"] ?? {};
  const toolsCore = jobs["tools-core"] ?? {};
  const toolsR0 = jobs["tools-r0"] ?? {};
  const toolsTs7Producer = jobs["tools-ts7-producer"] ?? {};
  const toolsTs7Oracles = jobs["tools-ts7-oracles"] ?? {};
  const required = jobs["semctx-required"] ?? {};

  if (!commands(rustApp).includes("node scripts/ci-rust-product-test.mjs --scope=app")) {
    problems.push("rust-app: missing native app test runner");
  }
  if (!commands(rustCrates).includes("node scripts/ci-rust-product-test.mjs --scope=crates")) {
    problems.push("rust-crates: missing native crate discovery runner");
  }

  for (const [name, job] of [
    ["rust-app", rustApp],
    ["rust-crates", rustCrates],
    ["native-qualify", nativeQualify],
    ["tools-core", toolsCore],
    ["tools-r0", toolsR0],
    ["tools-ts7-producer", toolsTs7Producer],
    ["tools-ts7-oracles", toolsTs7Oracles],
  ] as const) {
    if (!commands(job).includes("git diff --exit-code HEAD")) {
      problems.push(`${name}: must verify tested source remains unchanged`);
    }
  }

  const qualCmds = commands(nativeQualify);
  if (
    !qualCmds.includes("scripts/build-native-product.ts")
    || !qualCmds.includes("--runtime native")
    || !qualCmds.includes("--cli")
    || !qualCmds.includes("--mcp")
    || !qualCmds.includes("--plan")
    || !qualCmds.includes("--os")
  ) {
    problems.push("native-qualify: real CLI/MCP artifact qualification is incomplete");
  }

  const coreCmds = commands(toolsCore);
  for (const crate of ["gates", "qualification"]) {
    if (!coreCmds.includes(`cargo test --manifest-path tools/${crate}/Cargo.toml --locked`)) {
      problems.push(`tools-core: missing tests for tools/${crate}`);
    }
  }

  const r0Native = (toolsR0.steps ?? []).find(
    (step) => step.name === "Execute native T00 tests in release",
  );
  if (
    r0Native?.env?.GOPORT_LIB_PARSE_SNAPSHOT !== "0"
    || r0Native?.env?.GOPORT_LIB_SNAPSHOT !== "0"
    || r0Native?.env?.RUST_TEST_THREADS !== "1"
  ) {
    problems.push("tools-r0: native T00 tests must run with snapshot switches at 0 and RUST_TEST_THREADS=1");
  }

  const r0Observer = (toolsR0.steps ?? []).find(
    (step) => step.name === "Exercise T00 observer comparators and recipe CLI",
  );
  if (
    r0Observer?.env?.GOPORT_LIB_PARSE_SNAPSHOT !== "0"
    || r0Observer?.env?.GOPORT_LIB_SNAPSHOT !== "0"
  ) {
    problems.push("tools-r0: observer comparators must run with both snapshot switches at 0");
  }
  if (
    !(r0Observer?.run ?? "").includes(
      " -- --skip comparator_native_relation_report_preserves_exact_descriptor_dev",
    )
  ) {
    problems.push("tools-r0: observer comparator test invocation changed");
  }
  for (const check of [
    "python -B tools/rust-ts-r0/qualification/successor/test_propose_protocol.py -v",
    "python -B rust/typescript-index/examples/test_usage_report.py",
  ]) {
    const lines = (r0Observer?.run ?? "").split("\n").map((line) => line.trim());
    if (!lines.includes(check)) {
      problems.push(`tools-r0: missing ${check}`);
    }
  }
  const contractLines = commands(contract).split("\n").map((line) => line.trim());
  if (!contractLines.includes("python -B rust/typescript-index/examples/test_usage_report.py")) {
    problems.push("contract: missing python -B rust/typescript-index/examples/test_usage_report.py");
  }

  const producerCmds = commands(toolsTs7Producer);
  for (const flag of [
    "env.GOPORT_LIB_PARSE_SNAPSHOT.value='0'",
    "env.GOPORT_LIB_PARSE_SNAPSHOT.force=true",
    "env.GOPORT_LIB_SNAPSHOT.value='0'",
    "env.GOPORT_LIB_SNAPSHOT.force=true",
    "env.RUST_TEST_THREADS.value='1'",
    "env.RUST_TEST_THREADS.force=true",
  ]) {
    if (!producerCmds.includes(flag)) {
      problems.push(`tools-ts7-producer: missing live SDK control ${flag}`);
    }
  }

  const oracleCmds = commands(toolsTs7Oracles);
  for (const manifest of [
    "tools/t00-ts7-oracle-emit-helpers/Cargo.toml",
    "tools/t00-ts7-oracle-q-semantic/Cargo.toml",
    "tools/t00-ts7-oracle-q-syntax/Cargo.toml",
    "tools/t00-ts7-oracle-q-extraction/Cargo.toml",
    "tools/t00-ts7-oracle-sem-c/Cargo.toml",
  ]) {
    if (!oracleCmds.includes(manifest)) {
      problems.push(`tools-ts7-oracles: missing ${manifest}`);
    }
  }
  if (!oracleCmds.includes("rust-oracle-test --root")) {
    problems.push("tools-ts7-oracles: missing counted rust-oracle-test verifier");
  }

  const deps = Array.isArray(required.needs) ? [...required.needs].sort() : [];
  if (JSON.stringify(deps) !== JSON.stringify([...REQUIRED_JOBS].sort())) {
    problems.push("semctx-required: producer dependency list is incomplete");
  }
  if (required.if !== "always()") {
    problems.push("semctx-required: must run under if: always()");
  }
  if (
    classify.outputs?.run_native_preview !== "${{ steps.plan.outputs.run_native_preview }}"
    || classify.outputs?.native_preview !== "${{ github.event_name == 'pull_request' && github.repository == 'hoklims/semctx' && github.event.pull_request.head.repo.full_name == github.repository && (startsWith(github.head_ref, 'codex/semctx-native-analysis-') || steps.plan.outputs.run_native_preview == 'true') && 'required' || 'not_applicable' }}"
    || !isDeepStrictEqual(jobs["native-preview"], {
      needs: "classify",
      if: "needs.classify.outputs.native_preview == 'required'",
      permissions: { contents: "read" },
      uses: "$/.github/workflows/native-analysis-comparison.yml",
    })
  ) {
    problems.push("native-preview: scope is not bound to the PR");
  }
  const requiredStep = required.steps?.[0];
  if (
    requiredStep?.env?.PREVIEW_SCOPE !== "${{ needs.classify.outputs.native_preview }}"
    || requiredStep?.env?.PREVIEW_RESULT !== "${{ needs.native-preview.result }}"
    || !(requiredStep?.run ?? "").includes("required/success|not_applicable/skipped")
  ) {
    problems.push("semctx-required: native-preview result is not enforced");
  }

  return problems;
}

describe("Clean-slate CI wiring and proof invariants", () => {
  test("satisfies every execution, fail-closed, and proof invariant", () => {
    expect(wiringProblems(source)).toEqual([]);
  });

  test("rejects wiring mutants that drop producers, allow compile-only tests, or weaken controls", () => {
    const replacements: [string, string][] = [
      ["      - native-qualify\n", ""],
      ["      - rust-app\n", ""],
      ["name: semctx-required\n    if: always()", "name: semctx-required\n    if: success()"],
      ["--runtime native", "--runtime mock"],
      ["cargo test --manifest-path tools/gates/Cargo.toml --locked", "cargo test --manifest-path tools/gates/Cargo.toml --locked --no-run"],
      ["rust-oracle-test --root", "rust-oracle-disabled --root"],
      ["node scripts/ci-rust-product-test.mjs --scope=crates", "echo skipped"],
      ["GOPORT_LIB_PARSE_SNAPSHOT: \"0\"", "GOPORT_LIB_PARSE_SNAPSHOT: \"1\""],
      ["env.RUST_TEST_THREADS.force=true", "env.RUST_TEST_THREADS.force=false"],
      ["      - native-preview\n", ""],
      ["needs.native-preview.result", "needs.contract.result"],
      [" || steps.plan.outputs.run_native_preview == 'true'", ""],
      ["      run_native_preview: ${{ steps.plan.outputs.run_native_preview }}\n", ""],
      ["python -B tools/rust-ts-r0/qualification/successor/test_propose_protocol.py -v", ""],
      ["python -B rust/typescript-index/examples/test_usage_report.py", ""],
    ];
    for (const [before, after] of replacements) {
      expect(source.includes(before), `missing target: ${before}`).toBe(true);
      expect(wiringProblems(source.replace(before, after)).length, before).toBeGreaterThan(0);
    }
  });

  test("skips exactly one test name in the qualification replay target", () => {
    const skipped = "comparator_native_relation_report_preserves_exact_descriptor_dev";
    const crate = join(import.meta.dir, "../../tools/rust-ts-r0");
    const names = ["qualification", "src", "tests"].flatMap((tree) =>
      readdirSync(join(crate, tree), { recursive: true })
        .map(String)
        .filter((file) => file.endsWith(".rs"))
        .flatMap((file) =>
          [...readFileSync(join(crate, tree, file), "utf8").matchAll(/\b(?:fn|mod)\s+(?:r#)?(\w+)/g)].map(
            (match) => match[1]!,
          ),
        ),
    );
    expect(names.filter((name) => name.includes(skipped))).toEqual([skipped]);
  });

  test("rejects reintroducing the Windows milestone in any CI job", () => {
    const diagnostic = "PR CI must not invoke the T00 Windows milestone";
    expect(wiringProblems(source)).not.toContain(diagnostic);
    const workflow = Bun.YAML.parse(source) as Workflow;
    for (const job of Object.values(workflow.jobs)) {
      if (!Array.isArray(job.steps)) continue;
      const step = { run: "python tools/rust-ts-r0/qualification/run_windows_milestone.py" };
      job.steps.push(step);
      expect(wiringProblems(Bun.YAML.stringify(workflow))).toContain(diagnostic);
      job.steps.pop();
    }
  });
});

test("native comparison exercises the shipping commands in an isolated Rust bundle", () => {
  const path = join(import.meta.dir, "../../.github/workflows/native-analysis-comparison.yml");
  const comparison = (Bun.YAML.parse(readFileSync(path, "utf8")) as Workflow).jobs.compare!;
  const product = readFileSync(join(import.meta.dir, "../build-native-product.ts"), "utf8");
  const features = (Bun.TOML.parse(readFileSync(join(import.meta.dir, "../../rust/app/Cargo.toml"), "utf8")) as {
    features: Record<string, string[]>;
  }).features;
  for (const [platform, expected] of [["unix", 13], ["windows", 24]] as const) {
    const alias = `distribution-${platform}`;
    const flags = features[alias]!;
    expect(new Set(flags).size).toBe(expected);
    expect(flags).toContain(`${platform}-mcp-legacy-handoff-proof`);
    expect(flags).toContain("mcp-verify-authorization-proof");
    expect(flags.some((flag) => flag.startsWith("native-analysis-"))).toBe(false);
    expect(product).toContain(`"${alias}"`);
    expect(commands(comparison)).toContain(`distribution="${alias}"`);
  }
  const invocations = comparison.steps!.filter((step) => step.run?.includes("qualify_bundle.py"));
  expect(invocations.map((step) => step.name)).toEqual([
    "Exercise CLI and MCP in a new Rust-only bundle",
    "Check the preview index against the rehearsed bundle",
  ]);
  const rehearsal = invocations.filter((step) => step.name === "Exercise CLI and MCP in a new Rust-only bundle");
  expect(rehearsal).toHaveLength(1);
  expect(rehearsal[0]?.if).toBeUndefined();
  expect(rehearsal[0]?.["continue-on-error"]).toBeUndefined();
  expect(rehearsal[0]?.run?.trimEnd().split("\n")).toEqual([
    "set -euo pipefail",
    "cargo +1.95.0 build --release --locked --manifest-path tools/qualification/Cargo.toml --target-dir rust/app/target --bin semctx-qualification",
    'python -B rust/typescript-index/examples/qualify_bundle.py "$TARGET" "$RUNNER_TEMP/rehearsal"',
  ]);
  expect(commands(comparison)).toContain('app_features="$distribution,$app_features"');
  expect(commands(comparison)).toContain('--features "$app_features" --bin semctx --test task_create --test change_lists --test change_inspect');
  // The parser is a dependency of the mixed index. Cargo does not run
  // its unit tests when testing the consumer, even with partial-rust.
  const build = comparison.steps!.filter((step) => step.name === "Build the Rust compiler and pin its bytes into the private CLI");
  expect(build).toHaveLength(1);
  expect(build[0]?.if).toBeUndefined();
  expect(build[0]?.["continue-on-error"]).toBeUndefined();
  const lines = build[0]?.run?.trimEnd().split("\n") ?? [];
  expect(lines[0]).toBe("set -euo pipefail");
  expect(lines.filter((line) => line.includes("rust/rust-extract/Cargo.toml"))).toEqual([
    "cargo +1.95.0 test --release --locked --manifest-path rust/rust-extract/Cargo.toml --target-dir rust/app/target --package semctx-rust-extract --features pinned-wasm --lib --test frozen_input --test recorded_extraction -- --test-threads=3",
  ]);
});

test("the PR comparison checks out its head and runs the private index_repository submodule", () => {
  const path = join(import.meta.dir, "../../.github/workflows/native-analysis-comparison.yml");
  const parsed = Bun.YAML.parse(readFileSync(path, "utf8")) as Workflow & { on: unknown };
  expect(parsed.on).toEqual({ workflow_call: null });
  const compare = parsed.jobs.compare!;
  expect(compare.if).toBeUndefined();
  expect(compare["continue-on-error"]).toBeUndefined();
  expect(compare["timeout-minutes"]).toBe(60);
  expect(compare.defaults?.run?.shell).toBe("bash");
  const checkout = compare.steps!.filter((step) => step.uses?.startsWith("actions/checkout@"));
  expect(checkout).toHaveLength(1);
  expect(checkout[0]?.with).toEqual({
    ref: "${{ github.event.pull_request.head.sha }}",
    "persist-credentials": false,
  });
  const steps = compare.steps!;
  const test = steps.filter((step) => step.name === "Check the preview index against the rehearsed bundle");
  expect(test).toHaveLength(1);
  expect(steps.indexOf(test[0]!)).toBeGreaterThan(steps.findIndex((step) => step.name === "Exercise CLI and MCP in a new Rust-only bundle"));
  expect(test[0]?.if).toBeUndefined();
  expect(test[0]?.["continue-on-error"]).toBeUndefined();
  expect(test[0]?.shell).toBeUndefined();
  expect(test[0]?.env).toEqual({
    APP_FEATURES: "${{ steps.preview.outputs.features }}",
    SEMCTX_NATIVE_COMPILER_SHA256: "${{ steps.preview.outputs.compiler }}",
    SEMCTX_PINNED_RUST_BUILD_INPUT: "${{ steps.preview.outputs.grammar }}",
  });
  expect(test[0]?.run?.trimEnd().split("\n")).toEqual([
    "set -euo pipefail",
    'export SEMCTX_PREVIEW_TEST_BUNDLE="$RUNNER_TEMP/rehearsal/bin"',
    'cargo +1.95.0 test --release --locked --manifest-path rust/app/Cargo.toml --features "$APP_FEATURES" --test index_repository -- --list > "$RUNNER_TEMP/rehearsal/index-repository.list"',
    'cargo +1.95.0 test --release --locked --manifest-path rust/app/Cargo.toml --features "$APP_FEATURES" --test index_repository verify::native_preview:: -- --test-threads=3 | tee "$RUNNER_TEMP/rehearsal/index-repository.log"',
    'python -B rust/typescript-index/examples/qualify_bundle.py "$TARGET" "$RUNNER_TEMP/rehearsal" --check-index-tests',
    'git diff --exit-code HEAD',
  ]);
  const retained = steps.find((step) => step.name === "Preserve the measured differences");
  expect(retained?.with?.path).toContain("${{ runner.temp }}/rehearsal/index-repository.list");
  expect(retained?.with?.path).toContain("${{ runner.temp }}/rehearsal/index-repository.log");
});

test("native comparison uses the three supported release targets with their frozen references", () => {
  const path = join(import.meta.dir, "../../.github/workflows/native-analysis-comparison.yml");
  type Comparison = {
    "runs-on": string;
    strategy: { matrix: { include: Array<{ os: string; target: string; extension: string; sha: string }> } };
  };
  const { jobs } = Bun.YAML.parse(readFileSync(path, "utf8")) as { jobs: { compare: Comparison } };
  expect(jobs.compare?.["runs-on"]).toBe("${{ matrix.os }}");
  expect(jobs.compare?.strategy?.matrix).toEqual({ include: [
    { os: "ubuntu-latest", target: "linux-x64", extension: "tar.gz",
      sha: "77b42e59755c9817e323e50f6d6ff82e351707141e0cc1a0d8c1141ab58cdcda" },
    { os: "ubuntu-24.04-arm", target: "linux-arm64", extension: "tar.gz",
      sha: "95feedbba4542b804856d3cc24d595bba3a4293906f586e5e9d2765e52da1f90" },
    { os: "windows-latest", target: "win32-x64", extension: "zip",
      sha: "e1caeb4bb3864fe6a52e6f07a623c867d1541518965727c36d4970612ae0dc50" },
  ] });
});
