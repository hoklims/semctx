import { describe, expect, test } from "bun:test";
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";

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
      const step = { run: "python tools/rust-ts-r0/qualification/run_windows_milestone.py" };
      job.steps!.push(step);
      expect(wiringProblems(Bun.YAML.stringify(workflow))).toContain(diagnostic);
      job.steps!.pop();
    }
  });
});
