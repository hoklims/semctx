import { describe, expect, test } from "bun:test";
import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { planForPaths } from "../ci-plan";
import { HOST_CLI_SPECIFICATION } from "../prove-stable-delivery";
import { verificationSteps } from "../verify-pr";

const root = join(import.meta.dir, "..", "..");
const read = (path: string): string => readFileSync(join(root, path), "utf8");
const ci = read(".github/workflows/ci.yml");
const documentationLinks = read(".github/workflows/documentation-links.yml");
const release = read(".github/workflows/release.yml");
const stableDeliveryProof = read(".github/workflows/stable-delivery-proof.yml");
const publishing = read("docs/publishing.md");
const devcontainer = read(".devcontainer/Dockerfile");

interface WorkflowStep {
  name?: string;
  if?: string;
  uses?: string;
  run?: string;
  shell?: string;
  "continue-on-error"?: boolean | string;
  "working-directory"?: string;
  with?: Record<string, unknown>;
  env?: Record<string, unknown>;
}

interface WorkflowJob {
  name?: string;
  if?: string;
  "continue-on-error"?: boolean | string;
  defaults?: Record<string, unknown>;
  needs?: string | string[];
  environment?: string;
  permissions?: Record<string, string>;
  "runs-on": string;
  "timeout-minutes"?: number;
  strategy?: {
    "fail-fast"?: boolean;
    matrix?: Record<string, unknown> | string;
  };
  env?: Record<string, unknown>;
  steps: WorkflowStep[];
}

interface Workflow {
  on: Record<string, unknown>;
  permissions: Record<string, string>;
  concurrency?: Record<string, unknown>;
  defaults?: Record<string, unknown>;
  jobs: Record<string, WorkflowJob>;
}

const ciWorkflow = Bun.YAML.parse(ci) as Workflow;
const documentationLinksWorkflow = Bun.YAML.parse(documentationLinks) as Workflow;
const releaseWorkflow = Bun.YAML.parse(release) as Workflow;
const stableDeliveryProofWorkflow = Bun.YAML.parse(stableDeliveryProof) as Workflow;
const job = (workflow: Workflow, name: string): WorkflowJob => {
  const selected = workflow.jobs[name];
  if (selected === undefined) {
    throw new Error(`workflow job not found: ${name}`);
  }
  return selected;
};

const executableShell = (run: string): string => run
  .split("\n")
  .filter((line) => !line.trimStart().startsWith("#"))
  .join("\n");

const verifierBindingProblems = (source: string, stepName: string): string[] => {
  const workflow = Bun.YAML.parse(source) as Workflow;
  const prove = job(workflow, "deliver").steps.find(
    (step) => step.name === stepName,
  );
  const run = executableShell(prove?.run ?? "");
  const fragments = [
    'verifier_sha="$(git rev-parse HEAD)"',
    "git diff --quiet --exit-code",
    "git diff --cached --quiet --exit-code",
    'SEMCTX_PROOF_TOOL_SHA="$verifier_sha"',
  ];
  const problems = fragments.filter((fragment) => !run.includes(fragment));
  const positions = fragments.map((fragment) => run.indexOf(fragment));
  if (positions.some((position, index) => index > 0 && position <= positions[index - 1]!)) {
    problems.push("verifier binding order");
  }
  return problems;
};

const unpinnedActions = (workflow: Workflow): string[] => Object.values(workflow.jobs)
  .flatMap((workflowJob) => workflowJob.steps)
  .flatMap((step) => step.uses === undefined ? [] : [step.uses])
  .filter((uses) => !/@[0-9a-f]{40}$/.test(uses));

const publicIdentityProblems = (source: string): string[] => {
  const workflow = Bun.YAML.parse(source) as Workflow;
  const run = executableShell(job(workflow, "identity").steps
    .map((step) => step.run ?? "")
    .join("\n"));
  return [
    'test "$npm_sha" = "$sha"',
    'test "$stable_sha" = "$sha"',
    'test "$release_tag" = "$tag"',
  ].filter((fragment) => !run.includes(fragment));
};

const unconditionalReleaseStep = (step: WorkflowStep): boolean =>
  step.if === undefined && step["continue-on-error"] === undefined
  && step["working-directory"] === undefined
  && (step.shell === undefined || step.shell === "bash");

const releaseVerifier = 'cargo run --manifest-path tools/gates/Cargo.toml --locked --release -- verify-release-group --group "$GROUP_NAME" --index "$GROUP_INDEX" --total "$GROUP_TOTAL" --receipt "$RUNNER_TEMP/source.json"';
const releaseGroups = ["bun-1", "bun-2", "bun-3", "bun-4", "rust-tools", "rust-product"];
const releaseTagOnly = "github.ref_type == 'tag' && startsWith(github.ref, 'refs/tags/v')";

const releaseVerificationProblems = (workflow: Workflow): string[] => {
  const verify = job(workflow, "verify");
  const directSteps = (command: string): number[] => verify.steps.flatMap((step, index) =>
    executableShell(step.run ?? "").trim() === command && unconditionalReleaseStep(step) ? [index] : [],
  );
  const canonical = directSteps(releaseVerifier);
  const provision = directSteps("rustup toolchain install 1.95.0 --profile minimal --component rustfmt --component clippy");
  const problems = [];
  if (verify["timeout-minutes"] !== 60 || verify["runs-on"] !== "ubuntu-latest"
      || JSON.stringify(verify.strategy?.matrix) !== JSON.stringify({ group: releaseGroups })) {
    problems.push("six release groups required");
  }
  const verifier = verify.steps[canonical[0] ?? -1];
  if (verifier?.env?.SEMCTX_PROCESS_HELPER !== "${{ github.workspace }}/tools/gates/target/release/semctx-gates") {
    problems.push("missing process supervisor for Rust tests");
  }
  if (verifier?.env?.GROUP_NAME !== "${{ matrix.group }}" || verifier?.env?.GROUP_INDEX !== "${{ strategy.job-index }}"
      || verifier?.env?.GROUP_TOTAL !== "${{ strategy.job-total }}") {
    problems.push("release group identity must come from the matrix");
  }
  const rg = verify.steps.findIndex(step => step.name === "Provision the source fallback dependency");
  const upload = verify.steps.findIndex(step => step.uses?.startsWith("actions/upload-artifact@")
    && step.with?.name === "release-source-${{ matrix.group }}" && step.with?.path === "${{ runner.temp }}/source.json"
    && step.with?.["if-no-files-found"] === "error");
  if (rg < 0 || !unconditionalReleaseStep(verify.steps[rg]!) || !(rg < canonical[0]! && canonical[0]! < upload)
      || !unconditionalReleaseStep(verify.steps[upload]!)) problems.push("group prerequisites or receipt missing");
  const build = job(workflow, "build-native");
  const download = build.steps.findIndex(step => step.uses?.startsWith("actions/download-artifact@")
    && step.with?.pattern === "release-source-*" && step.with?.path === "${{ runner.temp }}/source-groups"
    && step.with?.["merge-multiple"] !== true);
  const check = build.steps.findIndex(step => step.run === 'bun scripts/check-release-groups.ts "$RUNNER_TEMP/source-groups" "$GITHUB_SHA"');
  const compile = build.steps.findIndex(step => step.name === "Build and archive platform native binaries");
  if (!(download >= 0 && download < check && check < compile) || !unconditionalReleaseStep(build.steps[download]!)
      || !unconditionalReleaseStep(build.steps[check]!) || build.if !== releaseTagOnly || build["continue-on-error"] !== undefined) {
    problems.push("every platform needs all six results");
  }
  if (verify.if !== "github.repository == 'hoklims/semctx'" || verify["continue-on-error"] !== undefined
    || workflow.defaults !== undefined || verify.defaults !== undefined) {
    problems.push("release verification job must fail closed");
  }
  if (canonical.length !== 1 || provision.length !== 1) {
    problems.push("unconditional pinned Rust provisioning and canonical verifier required");
  }
  const verifyBuild = verify.steps.findIndex((step) => executableShell(step.run ?? "")
    .split("\n").some((line) => line.trim() === "bun run cli:build"));
  const verifyUpload = verify.steps.findIndex((step) =>
    step.uses?.startsWith("actions/upload-artifact@") && step.with?.name === "npm-package");
  if (verifyBuild !== -1 || verifyUpload !== -1) {
    if (!(provision[0]! < canonical[0]! && canonical[0]! < verifyBuild && verifyBuild < verifyUpload)) {
      problems.push("release verification must precede package build and upload");
    }
  } else {
    const buildNative = workflow.jobs["build-native"];
    const packNpm = workflow.jobs["pack-npm"];
    const packBuild = packNpm?.steps.findIndex((step) => executableShell(step.run ?? "")
      .includes("scripts/build-cli-package.ts --release-manifest")) ?? -1;
    const packUpload = packNpm?.steps.findIndex((step) =>
      step.uses?.startsWith("actions/upload-artifact@") && step.with?.name === "npm-package") ?? -1;
    if (!(provision[0]! < canonical[0]! && buildNative?.needs === "verify"
      && packNpm?.needs === "build-native" && packBuild >= 0 && packBuild < packUpload)) {
      problems.push("release verification must precede multi-platform native build and npm package upload");
    }
  }
  return problems;
};

const CHECKOUT =
  "actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1";
const SETUP_PYTHON =
  "actions/setup-python@5fda3b95a4ea91299a34e894583c3862153e4b97 # v7.0.0";
const SETUP_BUN =
  "oven-sh/setup-bun@0c5077e51419868618aeaa5fe8019c62421857d6 # v2.2.0";
const SETUP_NODE =
  "actions/setup-node@949feb2413d6458794dcd2491c4babbbce0c15c1 # v7.1.0";
const UPLOAD_ARTIFACT =
  "actions/upload-artifact@cf430e030ddbb5b0abf93d22962f4752f3646cd9 # v7.0.2";
const DOWNLOAD_ARTIFACT =
  "actions/download-artifact@9000827ccba6bdab643e8b6fd33ac0654aef8333 # v8.0.2";
const REQUIRED_PRODUCERS = ["plan", "gates", "rust-gates", "rust-product-gates", "native-preview"];
const REQUIRE_PRODUCERS = [
  'test "$PLAN_RESULT" = "success"',
  'test "$GATES_RESULT" = "success"',
  'test "$RUST_RESULT" = "success"',
  'test "$RUST_PRODUCT_RESULT" = "success"',
  "",
].join("\n");

describe("CI governance", () => {
  test("uses safe triggers, least privilege, and PR-only cancellation", () => {
    expect(Object.keys(ciWorkflow.on).sort()).toEqual(["pull_request", "push"]);
    expect(ciWorkflow.on.pull_request).toBeNull();
    expect(ciWorkflow.on.push).toEqual({ branches: ["main"] });
    expect(ciWorkflow.permissions).toEqual({ contents: "read" });
    expect(ciWorkflow.concurrency?.["cancel-in-progress"]).toBe(
      "${{ github.event_name == 'pull_request' }}",
    );
    expect(ci).not.toContain("pull_request_target");
  });

  test("selects a bounded matrix from a full-depth immutable diff", () => {
    const plan = job(ciWorkflow, "plan");
    const gates = job(ciWorkflow, "gates");
    const checkout = plan.steps.find((step) =>
      step.uses?.startsWith("actions/checkout@"),
    );
    const python = gates.steps.find((step) =>
      step.uses?.startsWith("actions/setup-python@"),
    );
    const bun = gates.steps.find((step) =>
      step.uses?.startsWith("oven-sh/setup-bun@"),
    );

    expect(plan["runs-on"]).toBe("ubuntu-latest");
    expect(plan["timeout-minutes"]).toBe(10);
    expect(plan.steps.find((step) => step.name === "Select required verification lanes")?.run)
      .toContain("semctx-gates ci-plan --root");
    expect(gates.needs).toBe("plan");
    expect(gates.strategy).toEqual({
      "fail-fast": false,
      matrix: "${{ fromJSON(needs.plan.outputs.matrix) }}",
    });
    expect(gates["runs-on"]).toBe("${{ matrix.os }}");
    expect(checkout?.with).toEqual({
      ref: "${{ github.event.pull_request.head.sha || github.sha }}",
      "fetch-depth": 1,
      "persist-credentials": false,
    });
    const fetchIndex = plan.steps.findIndex((step) => step.name === "Fetch complete plan subjects");
    const fetch = plan.steps[fetchIndex];
    expect(fetchIndex).toBeGreaterThan(plan.steps.indexOf(checkout!));
    expect(fetchIndex).toBeLessThan(
      plan.steps.findIndex((step) => step.name === "Select required verification lanes"),
    );
    expect(fetch?.env).toEqual({ GH_TOKEN: "${{ github.token }}" });
    expect(fetch?.run).toContain("--unshallow");
    expect(fetch?.run).toContain('"+${SEMCTX_VERIFY_BASE}:refs/semctx/base"');
    expect(fetch?.run).toContain('"+${SEMCTX_VERIFY_HEAD}:refs/semctx/head"');
    expect(fetch?.run).not.toContain("git config");
    expect(python?.with?.["python-version"]).toBe("3.10");
    expect(bun?.with?.["bun-version"]).toBe("1.4.3");
    expect(ci).toContain("bun install --frozen-lockfile");
    expect(gates.steps.find((step) => step.name === "Run selected verification lane")?.run)
      .toContain("ci-run --root");
    expect(ci).not.toContain("bench:index-workers 24 100");
    expect(gates["timeout-minutes"]).toBe(60);
    expect(plan.env?.SEMCTX_VERIFY_BASE).toBe(
      "${{ github.event_name == 'pull_request' && github.event.pull_request.base.sha || github.event.before }}",
    );
    expect(gates.env?.SEMCTX_VERIFY_BASE).toBe(
      "${{ github.event_name == 'pull_request' && github.event.pull_request.base.sha || github.event.before }}",
    );
    expect(gates.env?.SEMCTX_CI_SHARD).toBe("${{ matrix.shard }}");
  });

  test("pins third-party actions and exposes one stable required check", () => {
    expect(ci).toContain(CHECKOUT);
    expect(ci).toContain(SETUP_PYTHON);
    expect(ci).toContain(SETUP_BUN);
    expect(ciWorkflow.jobs["semctx-required"]).toMatchObject({
      name: "semctx-required",
      if: "always()",
      needs: REQUIRED_PRODUCERS,
      "runs-on": "ubuntu-latest",
      "timeout-minutes": 10,
    });
    const required = job(ciWorkflow, "semctx-required").steps[0];
    expect(required?.env).toEqual({
      PLAN_RESULT: "${{ needs.plan.result }}",
      GATES_RESULT: "${{ needs.gates.result }}",
      RUST_RESULT: "${{ needs.rust-gates.result }}",
      RUST_PRODUCT_RESULT: "${{ needs.rust-product-gates.result }}",
    });
    expect(required?.run).toBe(REQUIRE_PRODUCERS);
    expect(ci).not.toMatch(/uses:\s+\S+@v\d/);
  });

  test("keeps T00 Windows milestone configuration out of PR CI", () => {
    expect(ci).not.toMatch(/T00_NATIVE_(?:CANDIDATE_SHA|REVIEW_SHA256)|t00-windows-milestone/);
  });

  test("refuses wiring mutants that drop the planner or accept skipped gates", () => {
    const assertRequired = (source: string) => {
      const workflow = Bun.YAML.parse(source) as Workflow;
      const required = job(workflow, "semctx-required");
      expect(required.if).toBe("always()");
      expect(required.needs).toEqual(REQUIRED_PRODUCERS);
      expect(required.steps[0]?.run).toBe(REQUIRE_PRODUCERS);
    };
    assertRequired(ci);
    for (const mutant of [
      ...REQUIRED_PRODUCERS.map(producer => ci.replace(
        `needs: [${REQUIRED_PRODUCERS.join(", ")}]`,
        `needs: [${REQUIRED_PRODUCERS.filter(name => name !== producer).join(", ")}]`,
      )),
      ci.replace('test "$RUST_RESULT" = "success"', "true"),
      ci.replace('test "$RUST_PRODUCT_RESULT" = "success"', "true"),
      ci.replace('test "$GATES_RESULT" = "success"', "true"),
      ci.replace("name: semctx-required\n    if: always()", "name: semctx-required\n    if: success()"),
    ]) {
      expect(() => assertRequired(mutant)).toThrow();
    }
  });

  test("archives each selected smoke report with a unique valid artifact name", () => {
    const gates = job(ciWorkflow, "gates");
    const upload = gates.steps.find((step) => step.name === "Archive complete worker benchmark report");
    expect(upload?.if).toBe("matrix.smoke == 'true' && (matrix.shard == '' || startsWith(matrix.shard, '1/'))");
    expect(upload?.with?.path).toBe("${{ runner.temp }}/worker-report.json");
    const materialize = gates.steps.find((step) => step.name === "Materialize the observed worker report");
    expect(materialize?.if).toBe(upload?.if);
    expect(materialize?.run).toContain('s.action.label === "worker equivalence smoke"');
    expect(materialize?.run).toContain("JSON.parse(s.outcome.stdout)");
    expect(gates.steps.indexOf(materialize!)).toBeLessThan(gates.steps.indexOf(upload!));
    expect(upload?.with?.["if-no-files-found"]).toBe("error");
    expect(gates.steps.indexOf(upload!)).toBeGreaterThan(
      gates.steps.findIndex((step) => step.name === "Run selected verification lane"),
    );
    for (const paths of [["scripts/test/benchmark-multicore-index.test.ts"], ["package.json"]]) {
      const plan = planForPaths(paths, () => true);
      for (const attempt of [1, 2]) {
        const names = plan.matrix.include.flatMap((lane, index) => {
          if (lane.smoke !== "true" || (lane.shard !== "" && !lane.shard.startsWith("1/"))) return [];
          const values: Record<string, string> = {
            "matrix.os": lane.os, "matrix.shard": lane.shard,
            "github.run_attempt": String(attempt), "strategy.job-index": String(index),
          };
          return [String(upload?.with?.name).replace(/\$\{\{\s*([\w.-]+)\s*\}\}/g, (_match, key: string) => {
            const value = values[key];
            if (value === undefined) throw new Error(`unsupported artifact-name expression: ${key}`);
            return value;
          })];
        });
        expect(names.length).toBe(2);
        expect(new Set(names).size).toBe(names.length);
        expect(names.every((name) => /^[\w.-]+$/.test(name))).toBe(true);
      }
    }
  });

  test("removes superseded workflow entry points", () => {
    for (const path of ["quality.yml", "test.yml", "plugin-runtime.yml"]) {
      expect(existsSync(join(root, ".github", "workflows", path))).toBe(false);
    }
  });

  test("keeps deterministic documentation checks required and network checks scheduled", () => {
    expect(verificationSteps({ base: "origin/main", skipDiff: true }).map((step) => step.argv)).toContainEqual([
      "bun",
      "scripts/documentation-integrity.ts",
    ]);
    expect(Object.keys(documentationLinksWorkflow.on).sort()).toEqual(["schedule", "workflow_dispatch"]);
    expect(documentationLinksWorkflow.permissions).toEqual({ contents: "read" });
    const externalLinks = job(documentationLinksWorkflow, "external-links");
    expect(externalLinks["timeout-minutes"]).toBe(15);
    expect(externalLinks.steps.map((step) => step.uses).filter(Boolean)).toEqual([
      CHECKOUT.replace(/ # .*/, ""),
      SETUP_BUN.replace(/ # .*/, ""),
    ]);
    expect(externalLinks.steps.some((step) => step.run === "bun run docs:check:external")).toBe(true);
    expect(unpinnedActions(documentationLinksWorkflow)).toEqual([]);
    expect(ci).not.toContain("docs:check:external");
  });
});

describe("release governance", () => {
  test("release supplies the compiled process supervisor to the Rust checks", () => {
    const verifier = job(releaseWorkflow, "verify").steps.find(step => step.run === releaseVerifier);
    expect(verifier?.env?.SEMCTX_PROCESS_HELPER).toBe("${{ github.workspace }}/tools/gates/target/release/semctx-gates");
    const missing = structuredClone(releaseWorkflow);
    delete job(missing, "verify").steps.find(step => step.run === releaseVerifier)!.env!.SEMCTX_PROCESS_HELPER;
    expect(releaseVerificationProblems(missing)).toContain("missing process supervisor for Rust tests");
  });

  test("release builds the transport fixture beside the supervisor on a clean Rust worker", () => {
    const steps = job(releaseWorkflow, "verify").steps;
    const fixture = steps.findIndex(step => step.name === "Build the native transport fixture");
    const check = steps.findIndex(step => step.run === releaseVerifier);
    const toolchain = steps.findIndex(step => step.name === "Provision the pinned Rust verification toolchain");
    expect(toolchain).toBeGreaterThan(0);
    expect(fixture).toBeGreaterThan(toolchain);
    expect(fixture).toBeLessThan(check);
    expect(steps[fixture]!.if).toBe("matrix.group == 'rust-tools'");
    expect(steps[fixture]!["continue-on-error"]).toBeUndefined();
    expect(steps[fixture]!.shell).toBe("bash");
    expect(steps[fixture]!.run?.trim()).toBe(
      'cargo build --manifest-path tools/gates/Cargo.toml --locked --release --bin semctx-gates-fixture\ntest -x "$GITHUB_WORKSPACE/tools/gates/target/release/semctx-gates-fixture"',
    );
    expect(steps[check]!.env?.SEMCTX_TRANSPORT_FIXTURE).toBe("${{ github.workspace }}/tools/gates/target/release/semctx-gates-fixture");
  });

  test("a release branch can run all checks but only a verified tag can start builds", () => {
    expect(releaseWorkflow.on).toEqual({ push: { branches: ["codex/semctx-release-*"], tags: ["v*"] } });
    const verify = job(releaseWorkflow, "verify");
    const tag = verify.steps.findIndex(step => step.name === "Verify release tag matches the package version and main ancestry");
    expect(tag).toBeGreaterThan(0);
    expect(verify.steps[tag]!.if).toBe(releaseTagOnly);
    expect(verify.steps[tag]!["continue-on-error"]).toBeUndefined();
    expect(verify.steps[tag]!.run).toContain('git merge-base --is-ancestor "$GITHUB_SHA" origin/main');
    expect(tag).toBeLessThan(verify.steps.findIndex(step => step.run === releaseVerifier));
    const notes = verify.steps.find(step => step.name === "Require reviewed release notes before anything is published");
    expect(unconditionalReleaseStep(notes!)).toBe(true);
    expect(notes?.run).toContain("apps/cli/package.json");
    expect(job(releaseWorkflow, "build-native").if).toBe(releaseTagOnly);
    const missing = structuredClone(releaseWorkflow);
    delete job(missing, "build-native").if;
    expect(releaseVerificationProblems(missing)).toContain("every platform needs all six results");
  });

  test("release provisions the same pinned navigation tools as CI before verification", () => {
    const verify = job(releaseWorkflow, "verify");
    const steps = verify.steps;
    const nav = steps.findIndex((step) => step.name === "Provision pinned Rust navigation tests");
    expect(nav).toBeGreaterThan(0);
    expect(nav).toBeLessThan(steps.findIndex((step) => step.run === releaseVerifier));
    expect(unconditionalReleaseStep(steps[nav]!)).toBe(true);
    const reference = job(ciWorkflow, "gates").steps.find((step) => step.name === "Provision pinned Rust navigation tests");
    expect(reference?.run).toBeDefined();
    expect(steps[nav]?.run).toBe(reference?.run);
  });

  test("release provisions ripgrep before the portable tests", () => {
    const steps = job(releaseWorkflow, "verify").steps;
    const rg = steps.findIndex(step => step.name === "Provision the source fallback dependency");
    expect(rg).toBeGreaterThan(0);
    expect(rg).toBeLessThan(steps.findIndex(step => step.run === releaseVerifier));
    expect(steps[rg]?.run?.trim()).toBe(
      'if ! command -v rg >/dev/null 2>&1; then\n  sudo apt-get update\n  sudo apt-get install --no-install-recommends -y ripgrep\nfi\nrg --version',
    );
  });

  test("missing, duplicate, reordered and unbound groups block the release", () => {
    for (const group of [releaseGroups.slice(1), [...releaseGroups, "bun-1"],
      [...releaseGroups.slice(0, -1), "bun-2"], [...releaseGroups].reverse()]) {
      const mutant = structuredClone(releaseWorkflow);
      job(mutant, "verify").strategy = { matrix: { group } };
      expect(releaseVerificationProblems(mutant)).toContain("six release groups required");
    }
    for (const name of ["Verify all source groups", "Download all source groups", "Upload source group result"]) {
      const mutant = structuredClone(releaseWorkflow);
      const step = Object.values(mutant.jobs).flatMap(j => j.steps).find(s => s.name === name);
      expect(step).toBeDefined();
      step!.if = "false";
      expect(releaseVerificationProblems(mutant)).not.toEqual([]);
    }
  });

  test("the composite Action pins every dependency even when report upload is disabled", () => {
    const action = Bun.YAML.parse(read("packages/github-action/action.yml")) as {
      runs: { using: string; steps: WorkflowStep[] };
    };
    expect(action.runs.using).toBe("composite");
    const references = action.runs.steps.flatMap(step => step.uses ? [step.uses] : []);
    expect(references).toEqual([
      SETUP_BUN.replace(/ # .*/, ""),
      UPLOAD_ARTIFACT.replace(/ # .*/, ""),
    ]);
    for (const reference of references) expect(reference).toMatch(/@[0-9a-f]{40}$/);
  });

  test("the release Action must use the same downloaded binary as the npm launcher", () => {
    const steps = job(releaseWorkflow, "smoke-native").steps;
    const index = steps.findIndex((step) => step.uses === "$/packages/github-action");
    const witness = steps[index + 1]!;
    expect(index).toBeGreaterThan(0);
    expect(unconditionalReleaseStep(witness)).toBe(true);
    expect(witness.run).toContain('test -s "$RUNNER_TEMP/semctx-action-download/$asset"');
    expect(witness.run).toContain('cmp "$installed" "$acquired"');
  });

  test("release branches exercise the real composite Action with report upload enabled", () => {
    const rehearsal = job(releaseWorkflow, "action-rehearsal");
    expect(rehearsal.if).toBe("github.repository == 'hoklims/semctx' && github.ref_type == 'branch'");
    expect(rehearsal.permissions).toEqual({ contents: "read" });
    expect(rehearsal["continue-on-error"]).toBeUndefined();
    const call = rehearsal.steps.findIndex(step => step.uses === "$/packages/github-action");
    expect(call).toBeGreaterThan(0);
    expect(rehearsal.steps[call]?.with).toEqual({
      "working-directory": "consumer-fixture", base: "HEAD^", head: "HEAD",
      "fail-on": "block", "upload-report": "true", "report-path": "verify.json",
    });
    expect(rehearsal.steps.every(unconditionalReleaseStep)).toBe(true);
    expect(rehearsal.steps[call + 1]?.run).toContain("sym:function:src/value.ts:value");
    expect(rehearsal["timeout-minutes"]).toBe(25);
    expect(rehearsal.steps[call + 1]).toMatchObject({ id: "reference" });
    expect(rehearsal.steps[call + 1]?.run).toContain('bytes.toString("base64")');
    expect(rehearsal).toMatchObject({
      outputs: { report_bytes: "${{ steps.reference.outputs.report_bytes }}" },
    });
    const readback = job(releaseWorkflow, "action-readback");
    expect(readback.needs).toEqual(["verify", "action-rehearsal"]);
    expect(readback.if).toBe(rehearsal.if);
    expect(readback.permissions).toEqual({});
    expect(readback["timeout-minutes"]).toBe(5);
    expect(readback["continue-on-error"]).toBeUndefined();
    expect(readback.steps.every(unconditionalReleaseStep)).toBe(true);
    expect(readback.steps[1]?.name).toBe("Wait for the report in this workflow run");
    const download = readback.steps[2];
    expect(download?.uses).toBe(DOWNLOAD_ARTIFACT.replace(/ # .*/, ""));
    expect(download?.with).toEqual({ name: "semctx-report", path: "${{ runner.temp }}/rehearsal-report" });
    expect(readback.steps[3]?.env).toEqual({ VERIFIED_REPORT: "${{ needs.action-rehearsal.outputs.report_bytes }}" });
    expect(readback.steps[3]?.run?.trim().split("\n")).toEqual([
      "set -euo pipefail",
      'test -n "$VERIFIED_REPORT"',
      'printf \'%s\' "$VERIFIED_REPORT" | base64 --decode > "$RUNNER_TEMP/verified-report.json"',
      'test -s "$RUNNER_TEMP/verified-report.json"',
      'cmp "$RUNNER_TEMP/verified-report.json" "$RUNNER_TEMP/rehearsal-report/verify.json"',
    ]);
  });

  test("release report visibility waits for this run and refuses ambiguous or foreign results", () => {
    const steps = job(releaseWorkflow, "action-readback").steps;
    const checks = steps.filter(s => s.name === "Wait for the report in this workflow run");
    expect(checks).toHaveLength(1);
    const script = checks[0]?.run?.trim().match(/^node --input-type=module <<'JS'\n([\s\S]+)\nJS$/)?.[1];
    if (!script) throw new Error("Missing report visibility check");
    const sha = "a".repeat(40);
    const artifact = { id: 21, name: "semctx-report", size_in_bytes: 420, expired: false,
      workflow_run: { id: 42, head_sha: sha }, digest: "sha256:" + "b".repeat(64) };
    const empty = { total_count: 0, artifacts: [] };
    const reply = (change: object = {}) => ({ total_count: 1, artifacts: [{ ...artifact, ...change }] });
    const check = (pages: object[], expected: boolean, calls: number) => {
      const probe = `
        const pages = ${JSON.stringify(pages)};
        const requests = [];
        globalThis.setTimeout = cb => cb();
        globalThis.fetch = async (url, opts) => {
          requests.push(url);
          if (opts.redirect !== "error" || !opts.signal || opts.headers?.authorization) throw new Error("unexpected request");
          const page = pages.shift();
          return { ok: !page.error, status: page.error ?? 200, json: async () => page };
        };
        let success = true;
        try { await (async () => { ${script} })(); } catch { success = false; }
        console.log(JSON.stringify({success, requests}));
      `;
      const result = Bun.spawnSync(["node", "--input-type=module", "-e", probe], {
        env: { PATH: process.env.PATH, GITHUB_API_URL: "https://api.example.invalid",
          GITHUB_REPOSITORY: "test/project", GITHUB_RUN_ID: "42", GITHUB_SHA: sha },
        stdout: "pipe", stderr: "pipe", timeout: 5000,
      });
      expect(result.exitCode).toBe(0);
      expect(JSON.parse(result.stdout.toString().trim().split("\n").at(-1)!)).toEqual({
        success: expected,
        requests: Array(calls).fill("https://api.example.invalid/repos/test/project/actions/runs/42/artifacts?name=semctx-report"),
      });
    };
    check([reply()], true, 1);
    check([empty, empty, reply()], true, 3);
    check(Array(5).fill(empty), false, 5);
    for (const invalid of [
      { error: 403 }, { total_count: 2, artifacts: [artifact, artifact] }, { total_count: 0, artifacts: [artifact] },
      reply({ name: "other" }), reply({ expired: true }), reply({ size_in_bytes: 0 }), reply({ digest: null }),
      reply({ workflow_run: { id: 41, head_sha: sha } }), reply({ workflow_run: { id: 42, head_sha: "other" } }),
    ]) check([invalid, reply()], false, 1);
  });

  test("replays published delivery proof without publication authority", () => {
    expect(Object.keys(stableDeliveryProofWorkflow.on)).toEqual(["workflow_dispatch"]);
    expect(stableDeliveryProofWorkflow.permissions).toEqual({});

    const identity = job(stableDeliveryProofWorkflow, "identity");
    const deliver = job(stableDeliveryProofWorkflow, "deliver");
    expect(deliver.needs).toBe("identity");
    expect(identity.permissions).toEqual({ contents: "read" });
    expect(deliver.permissions).toEqual({ contents: "read" });

    const mainCheckout = identity.steps.find((step) => step.uses?.startsWith("actions/checkout@"));
    expect(mainCheckout?.with?.ref).toBe("main");
    const deliverMainCheckout = deliver.steps.find(
      (step) => step.uses?.startsWith("actions/checkout@") && step.with?.path === undefined,
    );
    expect(deliverMainCheckout?.with?.ref).toBe("main");
    const releaseCheckout = deliver.steps.find(
      (step) => step.uses?.startsWith("actions/checkout@") && step.with?.path === "release-checkout",
    );
    expect(releaseCheckout?.with?.ref).toBe("${{ inputs.tag }}");

    const identityScripts = identity.steps.map((step) => step.run ?? "").join("\n");
    for (const required of [
      'test "$tag" = "v$version"',
      'git cat-file -t "refs/tags/$tag"',
      'git show "$sha:apps/cli/package.json"',
      'npm view "semctx@$version" gitHead',
      'test "$npm_sha" = "$sha"',
      'git/ref/heads/stable',
      'test "$stable_sha" = "$sha"',
      'releases/tags/$tag',
      'test "$release_tag" = "$tag"',
    ]) {
      expect(identityScripts).toContain(required);
    }

    const stepNames = deliver.steps.map((step) => step.name ?? "");
    expect(stepNames[0]).toBe("Reserve the delivery proof artifact");
    const reserve = deliver.steps[0];
    const upload = deliver.steps.find((step) => step.name === "Upload the delivery proof");
    expect(reserve?.run).toContain('"stage": "placeholder"');
    expect(reserve?.run).toContain('"schemaVersion": 2');
    expect(reserve?.run).toContain('"verifierSha": ""');
    expect(upload?.if).toBe("always()");
    expect(upload?.with?.["if-no-files-found"]).toBe("error");
    expect(upload?.with?.name).toBe("stable-delivery-proof-rerun");
    expect(reserve?.env?.SEMCTX_DELIVERY_PROOF_OUTPUT).toBe(
      deliver.steps.find(
        (step) => step.name === "Prove both hosts can install the already-published release",
      )?.env?.SEMCTX_DELIVERY_PROOF_OUTPUT,
    );
    expect(upload?.with?.path).toBe(
      "${{ runner.temp }}/delivery-proof/stable-delivery-proof.json",
    );

    const provision = deliver.steps.find((step) => step.name?.startsWith("Provision both host CLIs"));
    expect(provision?.run).toContain(HOST_CLI_SPECIFICATION.codex.specifier);
    expect(provision?.run).toContain(HOST_CLI_SPECIFICATION.claude.specifier);

    const prove = deliver.steps.find(
      (step) => step.name === "Prove both hosts can install the already-published release",
    );
    expect(prove?.env?.SEMCTX_RELEASE_CHECKOUT).toContain("release-checkout");
    expect(prove?.run).toContain('GITHUB_SHA="$RELEASE_SHA"');
    expect(verifierBindingProblems(
      stableDeliveryProof,
      "Prove both hosts can install the already-published release",
    )).toEqual([]);

    expect(stableDeliveryProof).toContain('"schemaVersion": 2');
    expect(stableDeliveryProof).toContain(CHECKOUT);
    expect(stableDeliveryProof).toContain(SETUP_BUN);
    expect(stableDeliveryProof).toContain(SETUP_NODE);
    expect(stableDeliveryProof).toContain(UPLOAD_ARTIFACT);
    expect(unpinnedActions(stableDeliveryProofWorkflow)).toEqual([]);
    expect(publicIdentityProblems(stableDeliveryProof)).toEqual([]);
    expect(stableDeliveryProof).not.toMatch(/npm publish|git push|gh release create/);
    expect(stableDeliveryProof).not.toContain("contents: write");
    expect(stableDeliveryProof).not.toContain("id-token: write");
  });

  test("detects every removal from the verifier SHA and clean-tree binding", () => {
    for (const fragment of [
      'verifier_sha="$(git rev-parse HEAD)"',
      "git diff --quiet --exit-code",
      "git diff --cached --quiet --exit-code",
      'SEMCTX_PROOF_TOOL_SHA="$verifier_sha"',
    ]) {
      const mutant = stableDeliveryProof.replace(fragment, "removed-by-mutation-test");
      expect(mutant).not.toBe(stableDeliveryProof);
      expect(verifierBindingProblems(
        mutant,
        "Prove both hosts can install the already-published release",
      )).not.toEqual([]);
    }
  });

  test("detects every weakened public identity comparison", () => {
    for (const fragment of [
      'test "$npm_sha" = "$sha"',
      'test "$stable_sha" = "$sha"',
      'test "$release_tag" = "$tag"',
    ]) {
      const mutant = stableDeliveryProof.replace(fragment, `# ${fragment}`);
      expect(mutant).not.toBe(stableDeliveryProof);
      expect(publicIdentityProblems(mutant)).not.toEqual([]);
    }
  });

  test("separates read-only verification, OIDC publication, and repository promotion", () => {
    const verify = job(releaseWorkflow, "verify");
    const buildNative = job(releaseWorkflow, "build-native");
    const packNpm = job(releaseWorkflow, "pack-npm");
    const publish = job(releaseWorkflow, "publish");
    const registryReady = job(releaseWorkflow, "registry-ready");
    const deliver = job(releaseWorkflow, "deliver");
    const promote = job(releaseWorkflow, "promote");

    expect(releaseWorkflow.permissions).toEqual({});
    expect(verify.permissions).toEqual({ contents: "read" });
    expect(buildNative.permissions).toEqual({ contents: "read" });
    expect(buildNative.needs).toBe("verify");
    expect(packNpm.permissions).toEqual({ contents: "read" });
    expect(packNpm.needs).toBe("build-native");
    expect(publish.permissions).toEqual({ "id-token": "write" });
    expect(registryReady.permissions).toEqual({});
    expect(registryReady.needs).toBe("publish");
    expect(deliver.permissions).toEqual({ contents: "read" });
    expect(deliver.needs).toBe("registry-ready");
    expect(promote.permissions).toEqual({ contents: "write" });
    expect(publish.environment).toBe("npm");
    const assets = job(releaseWorkflow, "stage-assets");
    const smoke = job(releaseWorkflow, "smoke-native");
    expect(assets.permissions).toEqual({ contents: "write" });
    expect(assets.needs).toBe("pack-npm");
    expect(smoke.permissions).toEqual({ contents: "read" });
    expect(smoke.needs).toBe("stage-assets");
    expect(publish.needs).toBe("smoke-native");
    for (const candidate of [assets, smoke]) {
      expect(candidate.if).toBeUndefined();
      expect(candidate["continue-on-error"]).toBeUndefined();
      expect(candidate.steps.every((step) => step.if === undefined && step["continue-on-error"] === undefined)).toBe(true);
      expect(candidate.steps[0]?.uses).toBe(CHECKOUT.replace(/ # .*/, ""));
      expect(candidate.steps[0]?.with).toEqual({
        ref: "${{ github.sha }}",
        "fetch-depth": 1,
        "persist-credentials": false,
      });
    }
    expect(smoke.steps.some((step) => step.uses === "$/packages/github-action")).toBe(true);
    expect(promote.needs).toBe("deliver");
    expect(verify["timeout-minutes"]).toBe(60);
    expect(publish["timeout-minutes"]).toBe(10);
    expect(promote["timeout-minutes"]).toBe(10);
  });

  test("pins actions and delegates validation to the canonical verifier", () => {
    const bunSteps = Object.values(releaseWorkflow.jobs).flatMap((releaseJob) =>
      releaseJob.steps.filter((step) => step.uses?.startsWith("oven-sh/setup-bun@")),
    );

    expect(release).toContain(CHECKOUT);
    expect(release).toContain(SETUP_NODE);
    expect(release).toContain(SETUP_PYTHON);
    expect(release).toContain(SETUP_BUN);
    expect(release).toContain(UPLOAD_ARTIFACT);
    expect(release).toContain(DOWNLOAD_ARTIFACT);
    expect(release).toContain("persist-credentials: false");
    expect(release).toContain("package-manager-cache: false");
    expect(release).toContain("no-cache: true");
    expect(release).toContain('"verifierSha": "$GITHUB_SHA"');
    // GitHub resolves the self-repository reference at the running workflow commit.
    // Both calls are local references to this exact commit.
    expect(unpinnedActions(releaseWorkflow)).toEqual(["$/packages/github-action", "$/packages/github-action"]);
    expect(bunSteps).toHaveLength(4);
    expect(bunSteps.map((step) => step.with?.["bun-version"])).toEqual([
      "1.4.3",
      "1.4.3",
      "1.4.3",
      "1.4.3",
    ]);

    const deliver = job(releaseWorkflow, "deliver");
    const upload = deliver.steps.find((step) => step.name === "Upload the delivery proof");
    expect(upload?.with?.path).toBe(
      "${{ runner.temp }}/delivery-proof/stable-delivery-proof.json",
    );
    expect(verifierBindingProblems(
      release,
      "Prove both hosts can install the immutable release candidate",
    )).toEqual([]);
    const prove = deliver.steps.find(
      (step) => step.name === "Prove both hosts can install the immutable release candidate",
    );
    expect(executableShell(prove?.run ?? "")).toContain('test "$verifier_sha" = "$GITHUB_SHA"');
    expect(publishing).toContain("repository-pinned Bun `1.4.3`");
    expect(devcontainer).toContain('bash -s "bun-v1.4.3"');
    expect(releaseVerificationProblems(releaseWorkflow)).toEqual([]);
    expect(release).not.toContain("bun run quality");
    expect(release).not.toContain("bun run plugin:check");
    expect(release).toContain("npm install --global npm@12.0.1");
    expect(release).toContain("npm pack --ignore-scripts");
    expect(release).toContain("pkg.gitHead = process.env.GITHUB_SHA");
    expect(release).toContain("sha256sum --check");
    expect(release).toContain('npm publish "$tarball" --access public --ignore-scripts');
    expect(release).toContain("GH_TOKEN: ${{ github.token }}");
    expect(release).toContain('git/ref/heads/stable"');
    expect(release).toContain("-F force=false");
    expect(release).toContain("npm_view_field()");
    expect(release).toContain("return 44");
    expect(release).toContain("grep -q 'HTTP 404'");
    expect(release).not.toContain("|| true");
    expect(release).not.toContain("credential.helper=!f()");
    expect(release).not.toMatch(/uses:\s+\S+@v\d/);
  });

  test.each([
    "# " + releaseVerifier,
    "echo " + releaseVerifier,
    releaseVerifier + " || true",
    "if false; then " + releaseVerifier + "; fi",
  ])("rejects a disabled release verifier: %s", (run) => {
    const mutant = structuredClone(releaseWorkflow);
    const verify = job(mutant, "verify").steps.find(
      (step) => step.run === releaseVerifier,
    );
    expect(verify).toBeDefined();
    verify!.run = run;
    expect(releaseVerificationProblems(mutant)).not.toEqual([]);
  });

  test.each([
    { if: "false" },
    { "continue-on-error": true },
    { shell: "bash {0} || true" },
    { "working-directory": "unverified-checkout" },
  ])("rejects release verifier execution overrides: %j", (override) => {
    const mutant = structuredClone(releaseWorkflow);
    const verify = job(mutant, "verify").steps.find(
      (step) => step.run === releaseVerifier,
    );
    expect(verify).toBeDefined();
    Object.assign(verify!, override);
    expect(releaseVerificationProblems(mutant)).not.toEqual([]);
  });

  test.each(["before Rust provisioning", "bypassed by native build", "after package upload"])(
    "rejects release verification %s",
    (position) => {
      const mutant = structuredClone(releaseWorkflow);
      if (position === "before Rust provisioning") {
        const steps = job(mutant, "verify").steps;
        const index = steps.findIndex((step) => step.run === releaseVerifier);
        expect(index).toBeGreaterThan(-1);
        const [verify] = steps.splice(index, 1);
        steps.splice(0, 0, verify!);
      } else if (position === "bypassed by native build") {
        delete job(mutant, "build-native").needs;
      } else {
        const packSteps = job(mutant, "pack-npm").steps;
        const uploadIdx = packSteps.findIndex(
          (step) => step.uses?.startsWith("actions/upload-artifact@") && step.with?.name === "npm-package",
        );
        expect(uploadIdx).toBeGreaterThan(-1);
        const [upload] = packSteps.splice(uploadIdx, 1);
        packSteps.unshift(upload!);
      }
      expect(releaseVerificationProblems(mutant)).not.toEqual([]);
    },
  );

  test("rejects inherited release execution overrides and a disabled Rust provisioner", () => {
    const workflowDefault = structuredClone(releaseWorkflow);
    workflowDefault.defaults = { run: { shell: "bash {0} || true" } };
    expect(releaseVerificationProblems(workflowDefault)).not.toEqual([]);
    const jobDefault = structuredClone(releaseWorkflow);
    job(jobDefault, "verify").defaults = { run: { "working-directory": "other-checkout" } };
    expect(releaseVerificationProblems(jobDefault)).not.toEqual([]);
    const ignoredFailure = structuredClone(releaseWorkflow);
    job(ignoredFailure, "verify")["continue-on-error"] = true;
    expect(releaseVerificationProblems(ignoredFailure)).not.toEqual([]);
    const missingRust = structuredClone(releaseWorkflow);
    const provision = job(missingRust, "verify").steps.find((step) => step.run?.startsWith("rustup toolchain install"));
    expect(provision).toBeDefined();
    provision!.if = "false";
    expect(releaseVerificationProblems(missingRust)).not.toEqual([]);
  });

  test("keeps repository code out of the OIDC publisher", () => {
    const publish = job(releaseWorkflow, "publish");
    const publishUses = publish.steps.flatMap((step) =>
      step.uses === undefined ? [] : [step.uses],
    );
    const publishRuns = publish.steps.flatMap((step) =>
      step.run === undefined ? [] : [step.run],
    );

    expect(publishUses).toContain(SETUP_NODE.replace(/ # .*/, ""));
    expect(publishUses).toContain(DOWNLOAD_ARTIFACT.replace(/ # .*/, ""));
    expect(publishUses.some((use) => use.startsWith("actions/checkout@"))).toBe(false);
    expect(publishRuns.join("\n")).not.toContain("bun install");
    expect(publishRuns.join("\n")).not.toContain("bun run");
    expect(publishRuns.join("\n")).not.toContain("python");

    const promote = job(releaseWorkflow, "promote");
    const promoteUses = promote.steps.flatMap((step) =>
      step.uses === undefined ? [] : [step.uses],
    );
    expect(promoteUses).toContain(CHECKOUT.replace(/ # .*/, ""));
    const promoteCheckout = promote.steps.find((step) => step.uses?.startsWith("actions/checkout@"));
    expect(promoteCheckout?.with).toEqual({
      ref: "${{ github.sha }}",
      "fetch-depth": 1,
      "persist-credentials": false,
    });
    const releaseStep = job(releaseWorkflow, "stage-assets").steps.find(
      (step) => step.name === "Stage native downloads as a prerelease before npm",
    );
    expect(releaseStep?.run).toContain('notes_file="docs/releases/v$version.md"');
    expect(releaseStep?.run).toContain('test -s "$notes_file"');
    expect(releaseStep?.run).toContain('--verify-tag --notes-file "$notes_file"');
    expect(releaseStep?.run).not.toContain("--generate-notes");
  });
});

describe("contributor governance", () => {
  test("provides a focused CODEOWNERS policy and PR checklist", () => {
    const codeowners = read(".github/CODEOWNERS");
    const template = read(".github/pull_request_template.md");

    expect(codeowners).toContain("/.github/ @hoklims");
    expect(codeowners).toContain("/CONTRIBUTING.md @hoklims");
    expect(codeowners).toContain(
      "/docs/contributing/public-contracts.md @hoklims",
    );
    expect(codeowners).toContain("/package.json @hoklims");
    expect(codeowners).toContain("/apps/cli/package.json @hoklims");
    expect(codeowners).toContain("/packages/app-services/package.json @hoklims");
    expect(codeowners).toContain("/docs/publishing.md @hoklims");
    expect(codeowners).toContain("/requirements-quality.txt @hoklims");
    expect(codeowners).toContain("/scripts/verify-pr.ts @hoklims");
    expect(codeowners).toContain("/docs/adr/ @hoklims");
    expect(codeowners).toContain("/docs/architecture/ @hoklims");
    expect(codeowners).toContain(
      "/packages/mcp-server/src/tool-contract.ts @hoklims",
    );
    expect(codeowners).toContain(
      "/packages/mcp-server/src/public-tool-error.ts @hoklims",
    );
    expect(codeowners).toContain(
      "/packages/mcp-server/src/repository-root.ts @hoklims",
    );
    expect(codeowners).toContain(
      "/packages/mcp-server/src/control-explorer.ts @hoklims",
    );
    expect(codeowners).toContain(
      "/packages/core/src/verify-report.ts @hoklims",
    );
    expect(codeowners).toContain("/packages/control-model/package.json @hoklims");
    expect(codeowners).toContain("/packages/control-model/src/ @hoklims");
    expect(codeowners).toContain(
      "/packages/control-model/test/fixtures/l0-conformance.ts @hoklims",
    );
    expect(codeowners).toContain(
      "/plugins/shared/skills/semctx-control/SKILL.md @hoklims",
    );
    expect(codeowners).toContain("/scripts/build-plugin-runtime.ts @hoklims");
    expect(codeowners).toContain("/.claude-plugin/marketplace.json @hoklims");
    expect(codeowners).toContain("/.agents/plugins/marketplace.json @hoklims");
    expect(codeowners).toContain("/plugins/claude-code/.mcp.json @hoklims");
    expect(codeowners).toContain("/plugins/semctx-control/.mcp.json @hoklims");
    expect(codeowners).not.toMatch(/^\*\s/m);
    expect(template).toContain("semctx-required");
    expect(template).toContain(
      "Public CLI, MCP, schema, or plugin contract changes",
    );
    expect(template).toContain("ROUTINE");
    expect(template).toContain("DOMAIN");
    expect(template).toContain("GOVERNED");
    expect(template).toContain("Governing ADR(s)");
    expect(template).toContain("Machine source(s) of truth");
    expect(template).toContain("Compatibility and migration impact");
    expect(template).toContain("N/A with a reason");
    // GitHub renders the template into the PR body, where neither a root-absolute nor a
    // `../` relative path resolves; only the canonical repository URL reaches the guide.
    expect(template).toContain(
      "(https://github.com/hoklims/semctx/blob/main/docs/contributing/public-contracts.md)",
    );
    expect(template).not.toContain("](../docs/");
    expect(template).not.toContain("](/docs/");
  });

  test("configures weekly dependency updates without automerge", () => {
    const dependabot = read(".github/dependabot.yml");

    for (const ecosystem of ["bun", "pip", "github-actions"]) {
      expect(dependabot).toContain(`package-ecosystem: ${ecosystem}`);
    }
    expect(dependabot.match(/interval: weekly/g)).toHaveLength(3);
    expect(dependabot.toLowerCase()).not.toContain("automerge");
  });

  test("pins ruff to the same version in requirements-quality.txt and ruff.toml", () => {
    const installed = read("requirements-quality.txt").match(/^ruff==(\S+)/m)?.[1];
    const required = read("ruff.toml").match(/^required-version\s*=\s*"==([^"]+)"/m)?.[1];

    expect(installed).toBeDefined();
    expect(required).toBeDefined();
    // ruff refuses to load a configuration whose required-version disagrees with the
    // running binary, so a bump that reaches only one of these files fails every lint
    // job with a configuration error rather than a lint finding.
    expect(required).toBe(installed);
  });
});
