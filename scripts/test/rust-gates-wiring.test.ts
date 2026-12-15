import { describe, expect, test } from "bun:test";
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { isDeepStrictEqual } from "node:util";

type Step = { name?: string; uses?: string; run?: string; if?: string; shell?: string; "continue-on-error"?: boolean; "working-directory"?: string; with?: Record<string, unknown>; env?: Record<string, string> };
type Job = { "runs-on"?: string; needs?: string | string[]; if?: string; "continue-on-error"?: boolean; "timeout-minutes"?: number | string; steps?: Step[]; strategy?: { matrix?: { os?: string[] } }; env?: Record<string, string>; defaults?: { run?: { shell?: string } }; outputs?: Record<string, string> };
type Workflow = { jobs: Record<string, Job> };

const source = readFileSync(join(import.meta.dir, "../../.github/workflows/ci.yml"), "utf8");
const countedOracles = "Verify counted TS7 oracle tools";
const admitOracles = "Verify both TS7 tool reports from all hosts";
const retainOracles = "Retain counted TS7 oracle executions";
const experimentalManifests = [
  "tools/rust-ts-r0-ts7-experimental/Cargo.toml",
  "tools/t00-ts7-oracle-emit-helpers/Cargo.toml",
  "tools/t00-ts7-oracle-q-semantic/Cargo.toml",
  "tools/t00-ts7-oracle-q-syntax/Cargo.toml",
];
const nativeCommand = (operation: string, manifest: string): string =>
  `cargo ${operation} --manifest-path ${manifest}${operation === "fmt" ? " --check" : operation === "clippy" ? " --locked --all-targets -- -D warnings" : " --locked"}${operation === "test" && manifest === "tools/rust-ts-r0-ts7-experimental/Cargo.toml" ? " --release" + producerControls : ""}`;
const producerControls = [
  "env.GOPORT_LIB_PARSE_SNAPSHOT.value='0'",
  "env.GOPORT_LIB_PARSE_SNAPSHOT.force=true",
  "env.GOPORT_LIB_SNAPSHOT.value='0'",
  "env.GOPORT_LIB_SNAPSHOT.force=true",
  "env.RUST_TEST_THREADS.value='1'",
  "env.RUST_TEST_THREADS.force=true",
].map(config => ` --config "${config}"`).join("");
const commands = (job: Job): string => (job.steps ?? []).map(step => (step.run ?? "")
  .split("\n").filter(line => !line.trimStart().startsWith("#")).join("\n")).join("\n");

function wiringProblems(text: string): string[] {
  const { jobs } = Bun.YAML.parse(text) as Workflow;
  const problems: string[] = [];
  const plan = jobs.plan ?? {};
  const gates = jobs.gates ?? {};
  const native = jobs["rust-gates"] ?? {};
  const product = jobs["rust-product-gates"] ?? {};
  const required = jobs["semctx-required"] ?? {};
  const normalized = (run: string | undefined): string[] => (run ?? "").split("\n")
    .map(line => line.trim()).filter(line => line !== "" && !line.startsWith("#"));
  const enforceStep = (job: Job, name: string, expected: string[], firstLineOnly = false): void => {
    const steps = (job.steps ?? []).filter(step => step.name === name);
    if (steps.length !== 1) { problems.push(`${name}: exactly one executable step is required`); return; }
    const step = steps[0]!;
    if (step.if !== undefined || (step["continue-on-error"] !== undefined && step["continue-on-error"] !== false)) problems.push(`${name}: conditional execution or ignored failure`);
    if (step.shell !== undefined && step.shell !== "bash") problems.push(`${name}: shell failure semantics changed`);
    if (step.env?.GATE_BIN !== undefined || step.env?.QUALIFICATION_BIN !== undefined) problems.push(`${name}: verifier executable override`);
    const actual = normalized(step.run);
    if (JSON.stringify(firstLineOnly ? actual.slice(0, 1) : actual) !== JSON.stringify(expected)) problems.push(`${name}: expected invocation is not executed`);
  };
  for (const [name, job] of Object.entries({ plan, gates, native, product })) {
    if (job.if !== undefined) problems.push(`${name}: producer may be skipped`);
    if (job.defaults?.run?.shell !== undefined && job.defaults.run.shell !== "bash") problems.push(`${name}: shell failure semantics changed`);
  }
  for (const [name, job] of Object.entries({ native, product })) {
    if (job.defaults?.run?.shell !== "bash") problems.push(`${name}: default shell must be bash on every OS`);
    if (job["timeout-minutes"] !== "${{ matrix.os == 'windows-latest' && 90 || 60 }}") {
      problems.push(`${name}: native per-OS timeout budget changed`);
    }
    const matrix = job.strategy?.matrix;
    if (job["runs-on"] !== "${{ matrix.os }}" || !matrix || Object.keys(matrix).length !== 1
      || JSON.stringify([...(matrix.os ?? [])].sort()) !== JSON.stringify(["ubuntu-latest", "windows-latest"])) {
      problems.push(`${name}: OS coverage is incomplete`);
    }
    enforceStep(job, "Require the tested source to remain unchanged", ["git diff --exit-code HEAD"]);
  }
  enforceStep(plan, "Select required verification lanes", ['tools/gates/target/release/semctx-gates ci-plan --root "$GITHUB_WORKSPACE" --base "$SEMCTX_VERIFY_BASE" --head "$SEMCTX_VERIFY_HEAD" --output "$SEMCTX_PLAN_PATH"'], true);
  enforceStep(gates, "Run selected verification lane", ['"$GATE_BIN" ci-run --root "$GITHUB_WORKSPACE" --plan "$RUNNER_TEMP/plan/gate-plan.json" --lane "$SEMCTX_LANE_INDEX" --receipt "$SEMCTX_RECEIPT"']);
  enforceStep(native, "Execute native Rust tests", [
    "cargo test --manifest-path tools/gates/Cargo.toml --locked",
    "cargo test --manifest-path tools/qualification/Cargo.toml --locked",
    ...experimentalManifests.map(manifest => nativeCommand("test", manifest)),
  ]);
  enforceStep(native, "Check Rust formatting and lints", [
    ...["fmt", "clippy"].flatMap(operation =>
      ["tools/gates/Cargo.toml", "tools/qualification/Cargo.toml", "tools/rust-ts-r0/Cargo.toml", ...experimentalManifests]
        .map(manifest => nativeCommand(operation, manifest))),
  ]);
  const planArgs = '--root "$GITHUB_WORKSPACE" --plan "$RUNNER_TEMP/plan/gate-plan.json"';
  enforceStep(native, countedOracles, ["q-extraction", "sem-c"].flatMap(tool => {
    const manifest = `tools/t00-ts7-oracle-${tool}/Cargo.toml`;
    return [
      nativeCommand("fmt", manifest), nativeCommand("clippy", manifest),
      `cargo run --manifest-path tools/gates/Cargo.toml --locked -- rust-oracle-test ${planArgs} --manifest-path ${manifest} > "$RUNNER_TEMP/ts7-oracle-${tool}.json"`,
    ];
  }));
  enforceStep(required, admitOracles, [
    `tools/gates/target/release/semctx-gates verify-oracle-receipts ${planArgs} --reports "$RUNNER_TEMP/oracle-reports"`,
  ]);
  // Match the complete artifact selector and destination. In particular, merging
  // downloads would let one OS overwrite the other OS's identically named reports.
  const transfer = (steps: Step[], inputs: Record<string, string>, upload = false): number => {
    const key = inputs.name === undefined ? "pattern" : "name";
    const matches = steps.filter(s => s.with?.[key] === inputs[key]);
    const step = matches[0];
    const action = upload ? "actions/upload-artifact@cf430e030ddbb5b0abf93d22962f4752f3646cd9"
      : "actions/download-artifact@9000827ccba6bdab643e8b6fd33ac0654aef8333";
    if (matches.length !== 1 || !step || step.uses !== action || !isDeepStrictEqual(step.with, inputs)
      || step.if !== (upload ? "always()" : undefined) || step["continue-on-error"]
      || (upload && step.name !== retainOracles)) return -1;
    return steps.indexOf(step);
  };
  const gatePlan = { name: "rust-gate-plan", path: "${{ runner.temp }}/plan" };
  const invocations = (steps: Step[], operation: string): number =>
    steps.flatMap(step => normalized(step.run)).filter(line => line.split(/\s+/).includes(operation)).length;
  const producers = native.steps ?? [];
  const run = producers.findIndex(s => s.name === countedOracles);
  const downloadPlan = transfer(producers, gatePlan);
  const upload = transfer(producers, {
    name: "ts7-oracle-tests-${{ matrix.os }}", path: "${{ runner.temp }}/ts7-oracle-*.json", "if-no-files-found": "error",
  }, true);
  const strategy = native.strategy;
  if (!strategy || !("fail-fast" in strategy) || strategy["fail-fast"] !== false
    || invocations(producers, "rust-oracle-test") !== 2
    || downloadPlan < 0 || downloadPlan >= run || upload <= run
    || !isDeepStrictEqual(producers[run]?.env, { SEMCTX_ORACLE_RUNNER: "${{ matrix.os }}" })
    || producers[run]?.["working-directory"] !== undefined) problems.push("TS7 oracle execution or retention is incomplete");
  const consumers = required.steps ?? [];
  const verify = consumers.findIndex(s => s.name === admitOracles);
  const reports = transfer(consumers, { pattern: "ts7-oracle-tests-*", path: "${{ runner.temp }}/oracle-reports" });
  const planInput = transfer(consumers, gatePlan);
  if (invocations(consumers, "verify-oracle-receipts") !== 1
    || planInput < 0 || planInput >= verify || reports < 0 || reports >= verify
    || consumers[verify]?.["working-directory"] !== undefined) problems.push("TS7 oracle receipt inputs are incomplete");
  enforceStep(native, "Execute all native T00 tests in release", ["cargo test --manifest-path tools/rust-ts-r0/Cargo.toml --locked --release"]);
  enforceStep(product, "Discover and execute native product workspaces", ['cargo run --manifest-path tools/gates/Cargo.toml --locked -- rust-test --root "$GITHUB_WORKSPACE" > "$RUNNER_TEMP/native-product-tests.json"']);
  enforceStep(product, "Build the candidate CLI and the native qualification runner", [
    'bun scripts/build-native-product.ts "$RUNNER_TEMP/native-artifacts/$SEMCTX_QUALIFICATION_OS" --plan "$RUNNER_TEMP/plan/gate-plan.json"',
    "cargo build --manifest-path tools/qualification/Cargo.toml --locked --release",
  ]);
  enforceStep(product, "Qualify the actual CLI and MCP artifacts", ['"$QUALIFICATION_BIN" --cli "$RUNNER_TEMP/native-artifacts/$SEMCTX_QUALIFICATION_OS/bin/semctx$SEMCTX_NATIVE_EXE" --mcp "$RUNNER_TEMP/native-artifacts/$SEMCTX_QUALIFICATION_OS/bin/semctx-mcp$SEMCTX_NATIVE_EXE" --runtime native --out "$RUNNER_TEMP/qualification" --plan "$RUNNER_TEMP/plan/gate-plan.json" --os "$SEMCTX_QUALIFICATION_OS"']);
  enforceStep(required, "Verify all planned lane receipts", ['tools/gates/target/release/semctx-gates aggregate --root "$GITHUB_WORKSPACE" --plan "$RUNNER_TEMP/plan/gate-plan.json" --receipts "$RUNNER_TEMP/receipts"']);
  enforceStep(required, "Verify all native qualification reports", ['tools/qualification/target/release/semctx-qualification verify --reports "$RUNNER_TEMP/qualifications" --plan "$RUNNER_TEMP/plan/gate-plan.json" --runtime native --native-artifacts "$RUNNER_TEMP/native-artifacts"']);
  if (gates.env?.GATE_BIN !== "tools/gates/target/release/semctx-gates${{ matrix.os == 'windows-latest' && '.exe' || '' }}") problems.push("gate executable identity changed or unsupported job env context");
  if (product.env?.QUALIFICATION_BIN !== "tools/qualification/target/release/semctx-qualification${{ matrix.os == 'windows-latest' && '.exe' || '' }}") problems.push("qualification executable identity changed or unsupported job env context");
  if (!commands(plan).includes("ci-plan --root")) problems.push("Rust planner is missing");
  if (!commands(gates).includes("ci-run --root")) problems.push("Rust executor is missing");
  if (gates.needs !== "plan" || native.needs !== "plan" || product.needs !== "plan") problems.push("producers must consume the plan");
  const dependencies = Array.isArray(required.needs) ? [...required.needs].sort() : [];
  if (JSON.stringify(dependencies) !== JSON.stringify(["gates", "native-preview", "plan", "rust-gates", "rust-product-gates"])) problems.push("required producers are incomplete");
  if (plan.outputs?.native_preview !== "${{ github.event_name == 'pull_request' && github.repository == 'hoklims/semctx' && github.event.pull_request.head.repo.full_name == github.repository && startsWith(github.head_ref, 'codex/semctx-native-analysis-') && 'required' || 'not_applicable' }}" ||
    !isDeepStrictEqual(jobs["native-preview"], {
      needs: "plan",
      if: "needs.plan.outputs.native_preview == 'required'",
      permissions: { contents: "read" },
      uses: "$/.github/workflows/native-analysis-comparison.yml",
    })) problems.push("native preview scope is not bound to the PR");
  const previewResult = required.steps?.find(step => step.name === "Check native preview result");
  if (!isDeepStrictEqual(previewResult?.env, {
    PREVIEW_SCOPE: "${{ needs.plan.outputs.native_preview }}",
    PREVIEW_RESULT: "${{ needs.native-preview.result }}",
  })) problems.push("native preview result is not bound to its producer");
  enforceStep(required, "Check native preview result", [
    'case "$PREVIEW_SCOPE/$PREVIEW_RESULT" in',
    "required/success|not_applicable/skipped) ;;",
    "*) exit 1 ;;",
    "esac",
  ]);
  if (required.if !== "always()") problems.push("aggregate must run after failures");
  const producerResults = { PLAN_RESULT: "plan", GATES_RESULT: "gates", RUST_RESULT: "rust-gates", RUST_PRODUCT_RESULT: "rust-product-gates" };
  const requireProducers = required.steps?.find(step => step.name === "Require all producers to succeed");
  for (const [field, producer] of Object.entries(producerResults)) {
    if (!commands(required).includes(`test "$${field}" = "success"`) || requireProducers?.env?.[field] !== `\${{ needs.${producer}.result }}`) problems.push(`missing strict ${field}`);
  }
  enforceStep(required, "Require all producers to succeed", [
    'test "$PLAN_RESULT" = "success"',
    'test "$GATES_RESULT" = "success"',
    'test "$RUST_RESULT" = "success"',
    'test "$RUST_PRODUCT_RESULT" = "success"',
  ]);
  if (!commands(required).includes("aggregate --root")) problems.push("receipt aggregation is missing");
  if (!commands(required).includes("semctx-qualification verify --reports")) problems.push("qualification admission is missing");
  enforceStep(native, "Exercise T00 observer comparators and recipe CLI", [
    "cargo clippy --manifest-path tools/rust-ts-r0/Cargo.toml --locked --features qualification-observer --test qualification_replay -- -D warnings",
    "cargo test --manifest-path tools/rust-ts-r0/Cargo.toml --locked --release --features qualification-observer --test qualification_replay comparator_ -- --skip comparator_native_relation_report_preserves_exact_descriptor_dev",
    "python -m unittest discover -s tools/rust-ts-r0/qualification -p 'test_*.py'",
    "python -m unittest discover -s tools/rust-ts-r0/qualification/supplement -p 'test_*.py'",
    "python -B tools/rust-ts-r0/qualification/successor/test_propose_protocol.py -v",
    "python -B rust/typescript-index/examples/test_usage_report.py",
  ]);
  const observer = (native.steps ?? []).find(step => step.name === "Exercise T00 observer comparators and recipe CLI");
  if (observer?.env?.GOPORT_LIB_PARSE_SNAPSHOT !== "0" || observer?.env?.GOPORT_LIB_SNAPSHOT !== "0") problems.push("observer comparators must run with both snapshot switches at 0");
  if (Object.values(jobs).some(job => commands(job).includes("run_windows_milestone.py"))) {
    problems.push("PR CI must not invoke the T00 Windows milestone");
  }
  for (const [job, name, diagnostic] of [
    [native, "Execute native Rust tests", "native Rust tests run before the JavaScript workspace is installed"],
    [product, "Discover and execute native product workspaces", "native product tests run before the JavaScript workspace is installed"],
  ] as const) {
    const steps = job.steps ?? [];
    const install = steps.findIndex(step => normalized(step.run).includes("bun install --frozen-lockfile"));
    const tests = steps.findIndex(step => step.name === name);
    const installStep = steps[install];
    if (install === -1 || tests === -1 || install > tests
      || installStep?.if !== undefined || installStep?.["working-directory"] !== undefined) problems.push(diagnostic);
  }
  const nativeCommands = commands(native);
  const productCommands = commands(product);
  if (!productCommands.includes("rust-test --root")) problems.push("new native product crates may escape testing");
  for (const crate of ["gates", "qualification"]) {
    if (!nativeCommands.includes(`cargo test --manifest-path tools/${crate}/Cargo.toml --locked`)) problems.push(`native ${crate} tests are missing`);
  }
  if (nativeCommands.includes("--no-run") || productCommands.includes("--no-run")) problems.push("compilation is not test execution");
  if (!productCommands.includes("--cli") || !productCommands.includes("--mcp") || !productCommands.includes("--runtime native") || !productCommands.includes("--plan") || !productCommands.includes("--os")) problems.push("artifact qualification inputs are incomplete");
  if (!commands(required).includes("--runtime native") || !commands(required).includes("--native-artifacts")) problems.push("native artifact verification inputs are incomplete");
  for (const [name, job] of Object.entries({ gates, native, product, required })) {
    if (job["continue-on-error"] || job.steps?.some(step => step["continue-on-error"])) problems.push(`${name} may ignore failure`);
  }
  const gateUpload = gates.steps?.find(step => step.uses?.startsWith("actions/upload-artifact@") && String(step.with?.name).startsWith("rust-gate-receipt-"));
  if (gateUpload?.if !== "always()" || gateUpload.with?.["if-no-files-found"] !== "error") problems.push("receipt retention can silently disappear");
  for (const [job, artifacts] of [
    [native, ["native-r0-optimized"]],
    [product, ["rust-product-tests", "rust-qualification", "rust-native-artifacts"]],
  ] as const) {
    for (const artifact of artifacts) {
      const upload = job.steps?.find(step => step.uses?.startsWith("actions/upload-artifact@") && step.with?.name === `${artifact}-\${{ matrix.os }}`);
      if (upload?.if !== "always()" || upload.with?.["if-no-files-found"] !== "error") problems.push(`${artifact}: evidence retention can silently disappear`);
    }
  }
  return problems;
}

describe("Rust gate invocation and admission", () => {
  test("requires both counted TS7 tools and the receipt verifier to execute", () => {
    const workflow = Bun.YAML.parse(source) as Workflow;
    const steps = [...workflow.jobs["rust-gates"]!.steps!, ...workflow.jobs["semctx-required"]!.steps!];
    for (const [title, operation, total] of [[countedOracles, "rust-oracle-test", 2], [admitOracles, "verify-oracle-receipts", 1]] as const) {
      const step = steps.find(s => s.name === title)!;
      const lines = step.run!.split("\n").filter(line => line.includes(operation));
      expect(lines).toHaveLength(total);
      for (const line of lines) {
        const command = line.trim();
        for (const replacement of ["", "echo " + command, command + " || true", command.replace("gate-plan.json", "other.json")]) {
          expect(wiringProblems(source.replace(command, replacement)), command).toContain(title + ": expected invocation is not executed");
        }
      }
    }
  });

  test("binds TS7 reports to both runners and preserves separate receipts through download", () => {
    const inspect = (edit: (producer: Step[], consumer: Step[], job: Job) => void) => {
      const workflow = Bun.YAML.parse(source) as Workflow;
      const job = workflow.jobs["rust-gates"]!;
      edit(job.steps!, workflow.jobs["semctx-required"]!.steps!, job);
      return wiringProblems(Bun.YAML.stringify(workflow));
    };
    expect(inspect(() => {})).toEqual([]);
    const producer = "TS7 oracle execution or retention is incomplete";
    const consumer = "TS7 oracle receipt inputs are incomplete";
    expect(inspect(steps => { steps.find(s => s.name === countedOracles)!.env!.SEMCTX_ORACLE_RUNNER = "ubuntu-latest"; })).toContain(producer);
    expect(inspect(steps => { steps.find(s => s.with?.name === "rust-gate-plan")!.if = "false"; })).toContain(producer);
    expect(inspect((_, __, job) => { Object.assign(job.strategy!, { "fail-fast": true }); })).toContain(producer);
    expect(inspect(steps => { steps.find(s => s.name === retainOracles)!.with!["if-no-files-found"] = "warn"; })).toContain(producer);
    expect(inspect((_, steps) => { steps.find(s => s.with?.pattern === "ts7-oracle-tests-*")!.with!["merge-multiple"] = true; })).toContain(consumer);
    expect(inspect((_, steps) => {
      const download = steps.findIndex(s => s.with?.pattern === "ts7-oracle-tests-*");
      steps.push(steps.splice(download, 1)[0]!);
    })).toContain(consumer);
    expect(inspect((_, steps) => {
      steps.push({ ...steps.find(s => s.name === admitOracles)!, name: "Duplicate verifier" });
    })).toContain(consumer);
  });

  test("requires release only for experimental producer tests", () => {
    for (const manifest of experimentalManifests) {
      const command = nativeCommand("test", manifest);
      const wrongProfile = command.includes(" --release")
        ? command.replace(" --release", "") : `${command} --release`;
      expect(source.includes(command), `missing required profile: ${manifest}`).toBe(true);
      expect(wiringProblems(source.replace(command, wrongProfile)))
        .toContain("Execute native Rust tests: expected invocation is not executed");
    }
  });
  test("requires forced live SDK and serial controls only for the producer test route", () => {
    for (const config of [
      "env.GOPORT_LIB_PARSE_SNAPSHOT.value='0'",
  "env.GOPORT_LIB_PARSE_SNAPSHOT.force=true",
      "env.GOPORT_LIB_SNAPSHOT.value='0'",
  "env.GOPORT_LIB_SNAPSHOT.force=true",
      "env.RUST_TEST_THREADS.value='1'",
  "env.RUST_TEST_THREADS.force=true",
    ]) {
      const argument = ` --config "${config}"`;
      expect(source.includes(argument), `missing producer control: ${config}`).toBe(true);
      const wrongValue = config.includes(".force=")
        ? argument.replace("=true", "=false") : argument.replace(/='[01]'/, "='9'");
      for (const replacement of ["", wrongValue]) {
        expect(wiringProblems(source.replace(argument, replacement)))
          .toContain("Execute native Rust tests: expected invocation is not executed");
      }
    }
  });
  test("rejects every omitted, duplicated or ignored experimental tooling route", () => {
    for (const manifest of experimentalManifests) {
      for (const operation of ["fmt", "clippy", "test"]) {
        const command = nativeCommand(operation, manifest);
        expect(source.includes(command), `missing ${operation} route: ${manifest}`).toBe(true);
        for (const replacement of ["true", `${command}\n          ${command}`, `${command} || true`]) {
          expect(wiringProblems(source.replace(command, replacement)).length, command).toBeGreaterThan(0);
        }
      }
    }
  });
  test("requires native execution, exact receipt admission and both required operating systems", () => {
    expect(wiringProblems(source)).toEqual([]);
  });

  test("both Rust producers reject exclusions, added hosts and runner substitutions", () => {
    for (const job of ["rust-gates", "rust-product-gates"]) {
      const prefix = source.indexOf("  " + job + ":");
      expect(prefix).toBeGreaterThan(0);
      for (const [before, after] of [
        ["os: [ubuntu-latest, windows-latest]", "os: [ubuntu-latest]"],
        ["os: [ubuntu-latest, windows-latest]", "os: [windows-latest]"],
        ["os: [ubuntu-latest, windows-latest]", "os: [ubuntu-latest, windows-latest, macos-15]"],
        ["os: [ubuntu-latest, windows-latest]", "os: [ubuntu-latest, windows-latest]\n        exclude: [{ os: windows-latest }]"],
        ["runs-on: ${{ matrix.os }}", "runs-on: ubuntu-latest"],
      ] as const) {
        const mutant = source.slice(0, prefix) + source.slice(prefix).replace(before, after);
        expect(mutant).not.toBe(source);
        expect(wiringProblems(mutant)).toContain((job === "rust-gates" ? "native" : "product") + ": OS coverage is incomplete");
      }
    }
  });

  test("rejects omissions and compile-only substitutions in the real workflow", () => {
    const replacements: [string, string][] = [
      ["needs: [plan, gates, rust-gates, rust-product-gates, native-preview]", "needs: [plan, gates, rust-product-gates, native-preview]"],
      ["needs: [plan, gates, rust-gates, rust-product-gates, native-preview]", "needs: [plan, rust-gates, rust-product-gates, native-preview]"],
      ["needs: [plan, gates, rust-gates, rust-product-gates, native-preview]", "needs: [plan, gates, rust-gates, native-preview]"],
      ["needs: [plan, gates, rust-gates, rust-product-gates, native-preview]", "needs: [plan, gates, rust-gates, rust-product-gates]"],
      ["needs.native-preview.result", "needs.gates.result"],
      ["required/success|not_applicable/skipped", "required/skipped|not_applicable/skipped"],
      ["needs.plan.outputs.native_preview == 'required'", "false"],
      ["startsWith(github.head_ref,", "endsWith(github.head_ref,"],
      ["aggregate --root", "aggregate-disabled --root"],
      ["semctx-qualification verify --reports", "semctx-qualification report-only --reports"],
      ["--runtime native --native-artifacts", "--runtime native"],
      ['test "$RUST_RESULT" = "success"', "true"],
      ['test "$RUST_PRODUCT_RESULT" = "success"', "true"],
      ["needs.rust-product-gates.result", "needs.rust-gates.result"],
      ["- name: Require all producers to succeed\n", "- name: Require all producers to succeed\n        if: false\n"],
      ["name: semctx-required\n    if: always()", "name: semctx-required\n    if: success()"],
      ["cargo test --manifest-path tools/gates/Cargo.toml --locked", "cargo test --manifest-path tools/gates/Cargo.toml --locked --no-run"],
      ["ci-run --root", "ci-run-disabled --root"],
      ["rust-test --root", "rust-test-disabled --root"],
    ];
    for (const [before, after] of replacements) {
      expect(source.includes(before), `mutant requires an actual enforcement target: ${before}`).toBe(true);
      expect(wiringProblems(source.replace(before, after)).length, before).toBeGreaterThan(0);
    }
  });

  test("rejects native Rust tests that run before the JavaScript workspace is installed", () => {
    const install = "      - run: bun install --frozen-lockfile\n";
    const tests = "      - name: Execute native Rust tests\n";
    expect(source.includes(install + tests)).toBe(true);
    const late = source.replace(install + tests, tests).replace("      - name: Execute all native T00 tests in release\n", install + "      - name: Execute all native T00 tests in release\n");
    expect(late).not.toBe(source);
    expect(wiringProblems(late)).toContain("native Rust tests run before the JavaScript workspace is installed");
    expect(wiringProblems(source.replace(install + tests, tests))).toContain("native Rust tests run before the JavaScript workspace is installed");
    for (const property of ["        if: matrix.os == 'ubuntu-latest'\n", "        working-directory: apps/cli\n"]) {
      const weakened = source.replace(install + tests, install + property + tests);
      expect(weakened).not.toBe(source);
      expect(wiringProblems(weakened)).toContain("native Rust tests run before the JavaScript workspace is installed");
    }
  });

  test("rejects a disabled or inert native qualification verifier", () => {
    const disabled = source.replace("- name: Verify all native qualification reports\n", "- name: Verify all native qualification reports\n        if: false\n");
    expect(disabled).not.toBe(source);
    expect(wiringProblems(disabled).length).toBeGreaterThan(0);
    const inert = source.replace("run: tools/qualification/target/release/semctx-qualification verify --reports", "run: echo tools/qualification/target/release/semctx-qualification verify --reports");
    expect(inert).not.toBe(source);
    expect(wiringProblems(inert).length).toBeGreaterThan(0);
  });

  test("skips exactly one test name in the qualification replay target", () => {
    const skipped = "comparator_native_relation_report_preserves_exact_descriptor_dev";
    // The target also compiles #[path] includes from ../src and ../tests: scan all three trees.
    const crate = join(import.meta.dir, "../../tools/rust-ts-r0");
    const names = ["qualification", "src", "tests"].flatMap(tree => readdirSync(join(crate, tree), { recursive: true }).map(String)
      .filter(file => file.endsWith(".rs"))
      .flatMap(file => [...readFileSync(join(crate, tree, file), "utf8").matchAll(/\b(?:fn|mod)\s+(?:r#)?(\w+)/g)].map(match => match[1]!)));
    expect(names.filter(name => name.includes(skipped))).toEqual([skipped]);
  });

  test("keeps bash as the native default shell", () => {
    for (const [job, variable] of [["native", "SEMCTX_PROCESS_HELPER"], ["product", "QUALIFICATION_BIN"]]) {
      const env = `    env:\n      ${variable}:`;
      const defaults = "    defaults:\n      run:\n        shell: bash\n" + env;
      expect(source.split(defaults).length).toBe(2);
      expect(wiringProblems(source.replace(defaults, env))).toContain(`${job}: default shell must be bash on every OS`);
    }
  });

  test("requires the observer comparators to run with both snapshot switches at 0 and only the DEV test skipped", () => {
    const name = "      - name: Exercise T00 observer comparators and recipe CLI\n";
    const env = "        env:\n          GOPORT_LIB_PARSE_SNAPSHOT: \"0\"\n          GOPORT_LIB_SNAPSHOT: \"0\"\n";
    expect(source.includes(env)).toBe(true);
    const switches = "observer comparators must run with both snapshot switches at 0";
    expect(wiringProblems(source.replace(env, ""))).toContain(switches);
    for (const variable of ["GOPORT_LIB_PARSE_SNAPSHOT", "GOPORT_LIB_SNAPSHOT"]) {
      const line = `          ${variable}: "0"\n`;
      expect(env.includes(line)).toBe(true);
      expect(wiringProblems(source.replace(env, env.replace(line, ""))), `${variable} removed`).toContain(switches);
      expect(wiringProblems(source.replace(env, env.replace(line, `          ${variable}: "1"\n`))), `${variable} not 0`).toContain(switches);
    }
    const invocation = "Exercise T00 observer comparators and recipe CLI: expected invocation is not executed";
    const skip = " -- --skip comparator_native_relation_report_preserves_exact_descriptor_dev";
    expect(source.includes(skip)).toBe(true);
    expect(wiringProblems(source.replace(skip, " -- --skip comparator_"))).toContain(invocation);
    expect(wiringProblems(source.replace(skip, ""))).toContain(invocation);
    const proposal = "python -B tools/rust-ts-r0/qualification/successor/test_propose_protocol.py -v";
    expect(source).toContain(proposal);
    for (const replacement of ["", proposal + " || true", proposal.replace(" -v", " --help")]) {
      expect(wiringProblems(source.replace(proposal, replacement))).toContain(invocation);
    }
    const usage = "python -B rust/typescript-index/examples/test_usage_report.py";
    expect(source).toContain(usage);
    for (const replacement of ["", usage + " || true", usage + " --help"]) {
      expect(wiringProblems(source.replace(usage, replacement))).toContain(invocation);
    }
    expect(source.includes(name)).toBe(true);
    expect(wiringProblems(source.replace(name, name + "        if: matrix.os == 'windows-latest'\n")))
      .toContain("Exercise T00 observer comparators and recipe CLI: conditional execution or ignored failure");
    expect(wiringProblems(source.replace(name, name + "        shell: bash {0}\n")))
      .toContain("Exercise T00 observer comparators and recipe CLI: shell failure semantics changed");
  });

  test("rejects reintroducing the Windows milestone in any PR CI job", () => {
    const diagnostic = "PR CI must not invoke the T00 Windows milestone";
    expect(wiringProblems(source)).not.toContain(diagnostic);
    const workflow = Bun.YAML.parse(source) as Workflow;
    for (const job of Object.values(workflow.jobs)) {
      const step = { run: "python tools/rust-ts-r0/qualification/run_windows_milestone.py" };
      (job.steps ??= []).push(step);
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
    expect(flags.some(flag => flag.startsWith("native-analysis-"))).toBe(false);
    expect(product).toContain(`"${alias}"`);
    expect(commands(comparison)).toContain(`distribution="${alias}"`);
  }
  const invocations = comparison.steps!.filter(step => step.run?.includes("qualify_bundle.py"));
  expect(invocations.map(step => step.name)).toEqual([
    "Exercise CLI and MCP in a new Rust-only bundle",
    "Check the preview index against the rehearsed bundle",
  ]);
  const rehearsal = invocations.filter(step => step.name === "Exercise CLI and MCP in a new Rust-only bundle");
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
  const build = comparison.steps!.filter(step => step.name === "Build the Rust compiler and pin its bytes into the private CLI");
  expect(build).toHaveLength(1);
  expect(build[0]?.if).toBeUndefined();
  expect(build[0]?.["continue-on-error"]).toBeUndefined();
  const lines = build[0]?.run?.trimEnd().split("\n") ?? [];
  expect(lines[0]).toBe("set -euo pipefail");
  expect(lines.filter(line => line.includes("rust/rust-extract/Cargo.toml"))).toEqual([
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
  const checkout = compare.steps!.filter(step => step.uses?.startsWith("actions/checkout@"));
  expect(checkout).toHaveLength(1);
  expect(checkout[0]?.with).toEqual({
    ref: "${{ github.event.pull_request.head.sha }}",
    "persist-credentials": false,
  });
  const steps = compare.steps!;
  const test = steps.filter(step => step.name === "Check the preview index against the rehearsed bundle");
  expect(test).toHaveLength(1);
  expect(steps.indexOf(test[0]!)).toBeGreaterThan(steps.findIndex(step => step.name === "Exercise CLI and MCP in a new Rust-only bundle"));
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
  const retained = steps.find(step => step.name === "Preserve the measured differences");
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
