import { Client } from "@modelcontextprotocol/client";
import { StdioClientTransport } from "@modelcontextprotocol/client/stdio";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { indexRepository } from "@semantic-context/app-services";
import type { TaskFrame } from "@semantic-context/core";
import { initWorkspace, openStore } from "@semantic-context/repository-store";
import { newChangeContract, writeChangeFile, writeKindFile } from "@semantic-context/semantic-engine";
import { join } from "node:path";

const [era, scenario, surface] = process.argv.slice(2);
const binary = process.env.SEMCTX_CONTROL_BIND_SCOPE_NATIVE;
const fixed = process.env.SEMCTX_CONTROL_BIND_SCOPE_FIXTURE;
if (fixed !== undefined) mkdirSync(fixed);
const scratch = realpathSync.native(fixed ?? mkdtempSync(join(tmpdir(), "semctx-bind-scope-")));
const root = join(scratch, "repository");
function seed() {
  const git = Bun.which("git");
  assert.ok(git);
  const run = (...args: string[]) => {
    const result = Bun.spawnSync([git, ...args], { cwd: root, stdout: "pipe", stderr: "pipe",
      env: { ...process.env, GIT_AUTHOR_DATE: "2026-01-01T00:00:00Z", GIT_COMMITTER_DATE: "2026-01-01T00:00:00Z" },
    });
    assert.equal(result.exitCode, 0, result.stderr.toString());
    return result.stdout.toString();
  };
  mkdirSync(join(root, "src"), { recursive: true });
  writeFileSync(join(root, "src/value.sql"), "CREATE TABLE account (id integer);\n");
  writeFileSync(join(root, ".gitignore"), ".semctx/\n");
  run("init", "-q");
  initWorkspace(root);
  writeChangeFile(root, newChangeContract({
    id: "change.rust-reconcile", statement: "Adjust SQL identity", lifecycle: "draft",
  }));
  writeKindFile(root, "goal", [{
    id: "goal.rust-reconcile", kind: "goal", statement: "Keep account identity explicit",
    status: "declared", provenance: "author", sourceRefs: [], repositoryLinks: [], relations: [], tags: [],
    appliesAtLevel: 2,
  }]);
  run("add", "-f", ".gitignore", ".semctx/config.json", ".semctx/semantic", "src");
  run("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "workspace");
  assert.equal(run("status", "--porcelain", "--untracked-files=all"), "");
  indexRepository(root, "2026-03-04T05:06:07.000Z");
  const frame: TaskFrame = { id: "task.rust-reconcile", rawTask: "Adjust SQL identity", mode: "bugfix",
    capabilities: [], observedBehavior: [], expectedBehavior: [], boundedContexts: [], hardInvariants: [],
    softConstraints: [], acceptanceEvidence: [], nonGoals: [], riskSurfaces: [], hypotheses: [],
    createdAt: "2026-03-04T05:06:07.000Z" };
  const store = openStore(root);
  try { store.saveTaskFrame(frame); } finally { store.close(); }
}
try {
  seed();
  const mode = era === "modern" ? { pin: "2026-07-28" as const } : "legacy" as const;
  const paths = [".semctx/semctx.db", ".git/index", ".semctx/semantic/goals.sem",
    ".semctx/semantic/changes/change.rust-reconcile.sem"];
  const snapshot = () => paths.map((path) => readFileSync(join(root, path)).toString("base64"));
  const before = snapshot();
  if (surface === "cli" || surface === "cli-frame" || surface === "cli-plan") {
    const verb = surface === "cli-frame" ? "frame-task"
      : surface === "cli-plan" ? "plan-change" : "bind-scope";
    const path = scenario === "unknown-coordinate" ? "src/missing.sql" : "src/value.sql";
    const relative = ".semctx/bindings.json";
    const input = scenario === "relative-input" ? join(root, relative) : join(scratch, "bindings.json");
    writeFileSync(input, JSON.stringify({
      ...(scenario === "reserved" ? { changeId: "change.injected" } : {}),
      ...(scenario === "empty-advisory" ? { taskFrameAdvisory: {} } : {}),
      ...(surface === "cli-plan" ? {
        rollbackDescription: "Restore the committed account definition",
        repositoryEditExpectations: scenario === "missing-required-edit" ? [] : [{
          schemaVersion: 1, editId: "edit.account", kind: "modify",
          path: scenario === "wrong-edit-path" ? "src/other.sql" : "src/value.sql",
          coordinateIds: [scenario === "wrong-edit-coordinate" ? "repo:mig:src/other.sql" : "repo:mig:src/value.sql"],
          expectedLiftedExpectationIds: [], acceptanceEvidenceIds: [], required: scenario !== "optional-edit-only",
        }],
      } : {}),
      explicitDiscoveries: [{ coordinateId: `repo:mig:${path}`, repositoryPath: path,
        evidenceId: "discovery:rust-value", evidenceProvenance: "test", scope: { kind: "file", path } }],
    }));
    const bytes = readFileSync(input);
    const front = binary === undefined
      ? [process.execPath, join(import.meta.dir, "../../../apps/cli/src/index.ts")] : [binary];
    const env: Record<string, string | undefined> = { ...process.env, NO_COLOR: "1" };
    if (binary !== undefined) {
      const git = Bun.which("git");
      assert.ok(git);
      const bin = join(scratch, "bin");
      mkdirSync(bin);
      symlinkSync(realpathSync.native(git), join(bin, "git"));
      assert.equal(Bun.which("bun", { PATH: bin }), null);
      env.PATH = bin;
    }
    const result = Bun.spawnSync([...front, "control", verb, "change.rust-reconcile",
      "--task-id", "task.rust-reconcile",
      ...(scenario === "missing-input" ? [] : ["--input", scenario === "relative-input" ? relative : input]),
      ...(scenario === "git-refs" ? ["--head", "HEAD", "--base", "main"] : [])],
      { cwd: root, env, stdout: "pipe", stderr: "pipe", timeout: 15_000 });
    assert.equal(result.signalCode, undefined);
    assert.deepEqual(readFileSync(input), bytes);
    assert.deepEqual(snapshot(), before);
    console.log(JSON.stringify({ exit: result.exitCode, stdout: result.stdout.toString(), stderr: result.stderr.toString() }));
  } else {

    const environment = Object.fromEntries(Object.entries(process.env).filter(
      (entry): entry is [string, string] => entry[1] !== undefined,
    ));
    delete environment.SEMCTX_ROOT;
    const pinScenario = ["malformed-discoveries-then-valid", "reserved-provenance-then-valid",
      "invalid-advisory-then-valid", "malformed-edit-then-valid"].includes(scenario ?? "");
    const client = new Client({ name: "scope-fixture", version: "0.1.0" },
      { versionNegotiation: { mode, probe: { timeoutMs: 10_000 } } });
    const name = surface === "plan" ? "semctx_control_plan_change"
      : surface === "frame" ? "semctx_control_frame_task" : "semctx_control_bind_scope";
    try {
      await client.connect(new StdioClientTransport({
        command: binary ?? process.execPath,
        args: binary === undefined ? [join(import.meta.dir, "../src/index.ts")] : ["--semctx-mcp-native-preview"],
        cwd: root, stderr: "pipe", env: pinScenario ? environment : { ...environment, SEMCTX_ROOT: root },
      }));
      if (scenario === "catalogue") {
        console.log(JSON.stringify((await client.listTools()).tools.filter((tool: { name: string }) => tool.name === name)));
      } else {
        const path = scenario === "unknown-coordinate" ? "src/missing.sql" : "src/value.sql";
        const command = {
          ...(surface === "plan" ? {
            rollbackDescription: "Restore the committed account definition",
            repositoryEditExpectations: scenario === "missing-required-edit" ? [] : [{
              schemaVersion: 1, editId: "edit.account", kind: "modify", path: "src/value.sql",
              coordinateIds: ["repo:mig:src/value.sql"], expectedLiftedExpectationIds: [],
              acceptanceEvidenceIds: [], required: scenario !== "optional-edit-only",
            }],
          } : {}),
          ...(scenario === "empty-advisory" ? { taskFrameAdvisory: {} } : {}),
          ...(scenario === "invalid-advisory" ? { taskFrameAdvisory: { altitudeCandidate: 7 } } : {}),
          schemaVersion: 1, taskFrameId: "task.rust-reconcile", changeId: "change.rust-reconcile",
          explicitDiscoveries: [{ coordinateId: `repo:mig:${path}`, repositoryPath: path,
            evidenceId: scenario === "padded-evidence-id" ? "  discovery:rust-value  " : "discovery:rust-value", evidenceProvenance: scenario === "authored-link-provenance" ? "plane_b_source" : "test", scope: { kind: "file", path } }],
        };
        if (pinScenario) {
          const first = join(scratch, "first");
          mkdirSync(first);
          const malformed = scenario === "malformed-edit-then-valid"
            ? { repositoryEditExpectations: [{ ...command.repositoryEditExpectations?.[0],
              oldRange: { start: -1, lines: 1 } }] }
            : scenario === "invalid-advisory-then-valid"
              ? { taskFrameAdvisory: { altitudeCandidate: 7 } }
            : { explicitDiscoveries: scenario === "malformed-discoveries-then-valid"
              ? {} : [{ ...command.explicitDiscoveries[0], evidenceProvenance: "plane_b_source" }] };
          const invalid = await client.callTool({ name,
            arguments: { repositoryRoot: first, command: { ...command, ...malformed } },
          });
          assert.equal(invalid.isError, true);
          assert.equal(invalid.content[0]?.type, "text");
          assert.match(JSON.stringify(invalid), /INVALID_ARGUMENTS/);
          console.log(JSON.stringify(invalid));
        }
        const result = await client.callTool({ name, arguments: { repositoryRoot: root, command } });
        if (pinScenario) assert.equal(result.isError, undefined);
        console.log(JSON.stringify(result));
      }
    } finally {
      await client.close();
      assert.deepEqual(snapshot(), before);
    }
  }
} finally { rmSync(scratch, { recursive: true, force: true }); }
