import { Client } from "@modelcontextprotocol/client";
import { StdioClientTransport } from "@modelcontextprotocol/client/stdio";
import assert from "node:assert/strict";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { buildPlanningBundle, BuildPlanningBundleCommandV1Schema } from "../../app-services/src/reconciliation-index";
import { indexRepository } from "@semantic-context/app-services";
import type { TaskFrame } from "@semantic-context/core";
import { initWorkspace, openStore } from "@semantic-context/repository-store";
import { newChangeContract, writeChangeFile, writeKindFile } from "@semantic-context/semantic-engine";
import { basename, dirname, join } from "node:path";

const [era, scenario] = process.argv.slice(2);
const cli = era === "cli";
const binary = process.env.SEMCTX_CONTROL_RECONCILE_DIFF_NATIVE;
const fixed = process.env.SEMCTX_CONTROL_RECONCILE_DIFF_FIXTURE;
if (fixed !== undefined) mkdirSync(fixed);
const scratch = realpathSync.native(fixed ?? mkdtempSync(join(tmpdir(), "semctx-reconcile-diff-")));
const root = join(scratch, process.platform === "win32" ? "physical" : "", "repository");
const git = Bun.which("git");
assert.ok(git);
const windows = process.platform === "win32";
const gitOnly = windows ? dirname(git) : join(scratch, "git-only");
if (!windows) {
  mkdirSync(gitOnly);
  symlinkSync(realpathSync.native(git), join(gitOnly, "git"));
  assert.deepEqual(readdirSync(gitOnly), ["git"]);
}
assert.equal(Bun.which("bun", { PATH: gitOnly }), null);
for (const name of Object.keys(process.env)) {
  if (name.startsWith("GIT_") || name.startsWith("GCM_")) delete process.env[name];
}
const gitConfig = join(scratch, "gitconfig");
writeFileSync(gitConfig, "");
process.env.GIT_CONFIG_GLOBAL = gitConfig;
process.env.GIT_CONFIG_NOSYSTEM = "1";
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
  run("config", "core.autocrlf", "false");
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
  const compareObservationEffects = !windows || binary !== undefined;
  const paths = [".semctx/semctx.db", ".semctx/config.json", "src/value.sql",
    ".semctx/semantic/goals.sem", ".semctx/semantic/changes/change.rust-reconcile.sem"];
  if (compareObservationEffects) paths.push(".git/index");
  const sidecars = [".semctx/semctx.db-shm", ".semctx/semctx.db-wal", ".semctx/verification-state.json"];
  const snapshot = () => ({
    files: paths.map((path) => readFileSync(join(root, path)).toString("base64")),
    sidecarPresence: compareObservationEffects ? sidecars.map((path) => existsSync(join(root, path))) : [],
  });
  let before = snapshot();
  const environment = Object.fromEntries(Object.entries(process.env).filter(
    (entry): entry is [string, string] => entry[1] !== undefined,
  ));
  delete environment.SEMCTX_ROOT;
  environment.PATH = gitOnly;
  if (binary !== undefined) environment.SEMCTX_MCP_RECONCILE_DIAGNOSTIC = "1";
  if (scenario === "process-bound") environment.SEMCTX_ROOT = root;

  const nativeAlias = binary !== undefined && basename(binary) === (windows ? "semctx-mcp.exe" : "semctx-mcp");
  const client = new Client({ name: "reconcile-fixture", version: "0.1.0" },
    { versionNegotiation: { mode, probe: { timeoutMs: 10_000 } } });
  const transport = new StdioClientTransport({
    command: binary ?? process.execPath,
    args: binary === undefined ? [join(import.meta.dir, "../src/index.ts")] : nativeAlias ? [] : ["--semctx-mcp-native-preview"],
    cwd: root, stderr: "pipe", env: environment,
  });
  let diagnostics = "";
  transport.stderr?.on("data", (chunk: Buffer) => {
    diagnostics = (diagnostics + chunk.toString()).slice(-4096);
  });
  try {
    if (!cli) await client.connect(transport);
    if (scenario === "reconcile-catalogue") {
      console.log(JSON.stringify((await client.listTools()).tools.filter((tool: { name: string }) => tool.name === "semctx_control_reconcile_diff")));
    } else {
      const path = "src/value.sql";
      const command = {
        rollbackDescription: scenario === "large-valid"
          ? String.raw`Replace the statement \" 🧪 `.repeat(2_000)
          : "Restore the committed account definition",
        repositoryEditExpectations: [{
          schemaVersion: 1, editId: "edit.account", kind: "modify", path,
          coordinateIds: ["repo:mig:src/value.sql"], expectedLiftedExpectationIds: [],
          acceptanceEvidenceIds: [], required: true,
        }],
        schemaVersion: 1, taskFrameId: "task.rust-reconcile", changeId: "change.rust-reconcile",
        explicitDiscoveries: [{ coordinateId: `repo:mig:${path}`, repositoryPath: path,
          evidenceId: "discovery:rust-value", evidenceProvenance: "test", scope: { kind: "file", path } }],
      };
      const edit = command.repositoryEditExpectations?.[0];
      assert.ok(edit);
      const bundle = buildPlanningBundle(root, BuildPlanningBundleCommandV1Schema.parse({
        ...command,
        ...(scenario === "valid-add" ? {
          repositoryEditExpectations: [{ ...edit, kind: "add", path: undefined, coordinateIds: undefined, newPath: "src/added.sql" }]
            .map(({path: _path, coordinateIds: _coordinates, ...added}) => added),
        } : {}),
        ...(scenario === "valid-delete" ? {
          repositoryEditExpectations: [{ ...edit, kind: "delete", oldPath: edit.path }]
            .map(({path: _path, ...deleted}) => deleted),
        } : {}),
        ...(scenario === "valid-references" ? {
          testReferences: ["fixture-sql-check"],
          candidateAnchors: [{ schemaVersion: 1, anchorId: "candidate.extra", kind: "path", value: "src/value.sql", provenance: "caller" }],
        } : {}),
      }) as Parameters<typeof buildPlanningBundle>[1]);
      const reconcileTool = "semctx_control_reconcile_diff";
      const first = join(scratch, "first");
      mkdirSync(first);
      if (["unknown-profile", "missing-scope", "bad-step", "wrong-binding"].includes(scenario ?? "")) {
        const malformed = structuredClone(bundle);
        if (scenario === "unknown-profile") Reflect.set(malformed.taskEnvelope, "profile", "unknown");
        else if (scenario === "missing-scope") Reflect.deleteProperty(malformed.taskEnvelope, "declaredReconciliationScope");
        else if (scenario === "bad-step") Reflect.set(malformed.semanticChangeSet.refinementSteps[0]!, "order", 9);
        else Reflect.set(malformed.taskEnvelope.resolvedBindings[0]!, "planningCommit", "mismatched");
        const invalid = await client.callTool({ name: reconcileTool,
          arguments: { repositoryRoot: first, input: { schemaVersion: 1, planningBundle: malformed } },
        });
        assert.match(JSON.stringify(invalid), /INVALID_ARGUMENTS/);
        console.log(JSON.stringify(invalid));
      }
      const aliasRequested = scenario === "same-root-alias" || scenario === "process-bound";
      const requested = scenario === "missing-workspace" ? first
        : aliasRequested ? join(scratch, "same-root-alias") : root;
      if (aliasRequested) symlinkSync(root, requested, windows ? "junction" : "dir");
      if (scenario === "large-valid") assert.ok(JSON.stringify(bundle).length > 32_767);
      const input = { schemaVersion: 1, planningBundle: bundle };
      const dirtyEdit = scenario === "dirty" || scenario === "dirty-staged";
      const applySqlEdit = (staged: boolean) => {
        writeFileSync(join(root, path), "CREATE TABLE account (id integer, serial integer);\n");
        if (staged) {
          const stage = Bun.spawnSync([git, "add", "--", path], { cwd: root, env: process.env });
          assert.equal(stage.exitCode, 0, stage.stderr.toString());
        }
      };
      if (!cli && dirtyEdit) {
        applySqlEdit(scenario === "dirty-staged");
        before = snapshot();
      }
      if (cli) {
        const relative = ".semctx/reconcile.json";
        const relativeInput = scenario === "relative-input" || scenario === "dirty-relative";
        const inputFile = relativeInput ? join(root, relative) : join(scratch, "reconcile.json");
        const supplied = relativeInput ? relative : inputFile;
        writeFileSync(inputFile, JSON.stringify(scenario === "non-object" ? [] : input));
        const retained = readFileSync(inputFile);
        const lateUnstage = scenario === "dirty-late-unstage";
        if (lateUnstage || ["dirty", "dirty-relative", "dirty-staged", "dirty-mixed", "dirty-late-wal"].includes(scenario ?? "")) {
          applySqlEdit(lateUnstage || scenario === "dirty-staged" || scenario === "dirty-mixed");
          if (scenario === "dirty-mixed") {
            writeFileSync(join(root, path), "CREATE TABLE account (id integer, serial bigint);\n");
          }
          before = snapshot();
        }
        const lateWal = scenario === "dirty-late-wal";
        const wal = join(root, ".semctx/semctx.db-wal");
        if (lateWal) {
          assert.ok(!windows && binary !== undefined);
          assert.equal(existsSync(wal), false);
          const gitLink = join(gitOnly, "git");
          environment.SEMCTX_FIXTURE_GIT = realpathSync.native(gitLink);
          environment.SEMCTX_FIXTURE_CHECK = join(scratch, "name-status-seen");
          environment.SEMCTX_FIXTURE_WAL = wal;
          rmSync(gitLink);
          writeFileSync(gitLink, `#!/bin/sh
for arg in "$@"; do
  if [ "$arg" = --name-status ]; then
    "$SEMCTX_FIXTURE_GIT" "$@" || exit $?
    if [ -f "$SEMCTX_FIXTURE_CHECK" ]; then
      printf 'late fixture sidecar' > "$SEMCTX_FIXTURE_WAL"
    else
      : > "$SEMCTX_FIXTURE_CHECK"
    fi
    exit 0
  fi
done
exec "$SEMCTX_FIXTURE_GIT" "$@"
`, { mode: 0o755 });
        }
        const front = binary === undefined
          ? [process.execPath, join(import.meta.dir, "../../../apps/cli/src/index.ts")] : [binary];
        const argv = [...front, "control", "reconcile-diff"];
        if (scenario !== "missing-input") argv.push(supplied);
        if (scenario === "git-refs") argv.push("--head", "HEAD", "--base", "main");
        const run = () => Bun.spawnSync(argv, { cwd: root, env: { ...environment, NO_COLOR: "1" },
          stdout: "pipe", stderr: "pipe", timeout: 15_000 });
        const stagedIndex = lateUnstage ? readFileSync(join(root, ".git/index")) : undefined;
        if (stagedIndex !== undefined) {
          assert.ok(!windows && binary !== undefined);
          const gitLink = join(gitOnly, "git");
          environment.SEMCTX_FIXTURE_GIT = realpathSync.native(gitLink);
          const count = join(scratch, "successful-full-index-diffs");
          environment.SEMCTX_FIXTURE_COUNT = count;
          environment.SEMCTX_FIXTURE_ACTOR_INDEX = join(scratch, "actor-index");
          rmSync(gitLink);
          writeFileSync(gitLink, `#!/bin/sh
for arg in "$@"; do
  if [ "$arg" = --full-index ]; then
    "$SEMCTX_FIXTURE_GIT" "$@" || exit $?
    read -r count < "$SEMCTX_FIXTURE_COUNT"
    count=$((count + 1))
    printf '%s\\n' "$count" > "$SEMCTX_FIXTURE_COUNT"
    if [ "$count" = "$SEMCTX_FIXTURE_UNSTAGE" ]; then
      "$SEMCTX_FIXTURE_GIT" reset --quiet HEAD -- src/value.sql || exit $?
      /bin/cp .git/index "$SEMCTX_FIXTURE_ACTOR_INDEX" || exit $?
    fi
    exit 0
  fi
done
exec "$SEMCTX_FIXTURE_GIT" "$@"
`, { mode: 0o755 });
          writeFileSync(count, "0\n");
          const observed = run();
          assert.equal(observed.exitCode, 0, observed.stderr.toString());
          assert.equal(JSON.parse(observed.stdout.toString()).terminalStatus, "REALIZED");
          assert.deepEqual(snapshot(), before);
          environment.SEMCTX_FIXTURE_UNSTAGE = readFileSync(count, "utf8").trim();
          assert.ok(Number(environment.SEMCTX_FIXTURE_UNSTAGE) > 1);
          writeFileSync(count, "0\n");
        }
        const result = run();
        if (stagedIndex !== undefined) {
          const status = Bun.spawnSync([git, "status", "--porcelain", "--", path], { cwd: root,
            env: { ...process.env, GIT_OPTIONAL_LOCKS: "0" } });
          assert.equal(status.stdout.toString(), ` M ${path}\n`);
          const actorIndex = readFileSync(environment.SEMCTX_FIXTURE_ACTOR_INDEX!);
          assert.notDeepEqual(actorIndex, stagedIndex);
          assert.deepEqual(readFileSync(join(root, ".git/index")), actorIndex);
          assert.deepEqual(snapshot(), {
            files: before.files.map((bytes, index) => paths[index] === ".git/index" ? actorIndex.toString("base64") : bytes),
            sidecarPresence: before.sidecarPresence,
          });
          writeFileSync(join(root, ".git/index"), stagedIndex);
          const gitLink = join(gitOnly, "git");
          rmSync(gitLink);
          symlinkSync(realpathSync.native(git), gitLink);
          const restored = run();
          assert.equal(restored.exitCode, 0, restored.stderr.toString());
          assert.equal(JSON.parse(restored.stdout.toString()).terminalStatus, "REALIZED");
        }
        assert.equal(result.signalCode, undefined);
        if (scenario === "dirty" || scenario === "dirty-relative" || scenario === "dirty-staged") {
          assert.equal(result.exitCode, 0, result.stderr.toString());
          assert.equal(JSON.parse(result.stdout.toString()).terminalStatus, "REALIZED");
        }
        if ((scenario === "dirty-mixed" || lateWal || lateUnstage) && binary !== undefined) {
          assert.equal(result.exitCode, 2);
          assert.equal(result.stdout.toString(), "");
        }
        if (lateWal) {
          assert.equal(readFileSync(wal, "utf8"), "late fixture sidecar");
          rmSync(wal);
          const gitLink = join(gitOnly, "git");
          rmSync(gitLink);
          symlinkSync(realpathSync.native(git), gitLink);
          const restored = Bun.spawnSync(argv, { cwd: root, env: { ...environment, NO_COLOR: "1" },
            stdout: "pipe", stderr: "pipe", timeout: 15_000 });
          assert.equal(restored.exitCode, 0, restored.stderr.toString());
          assert.equal(JSON.parse(restored.stdout.toString()).terminalStatus, "REALIZED");
        }
        assert.deepEqual(readFileSync(inputFile), retained);
        console.log(JSON.stringify({ exit: result.exitCode, stdout: result.stdout.toString(), stderr: result.stderr.toString() }));
      } else {
        if (scenario === "process-bound") {
          const gitLink = join(gitOnly, "git");
          if (!windows) rmSync(gitLink);
          try {
            const mismatch = await client.callTool({ name: reconcileTool, arguments: { repositoryRoot: first, input } });
            assert.match(JSON.stringify(mismatch), /REPOSITORY_ROOT_MISMATCH/);
            console.log(JSON.stringify(mismatch));
          } finally {
            if (!windows) symlinkSync(realpathSync.native(git), gitLink);
          }
          assert.equal(readdirSync(first).length, 0);
        }
        const started = performance.now();
        const result = await client.callTool({ name: reconcileTool, arguments: { repositoryRoot: requested, input } });
        if (binary !== undefined && result.isError && JSON.stringify(result).includes("INTERNAL_ERROR")) {
          const worker = diagnostics.split("\n").filter(line =>
            /^semctx MCP reconcile (?:capture failed: kind=\w+ elapsed_ms=\d+ budget_ms=\d+|worker failed: exit=(?:Some\(-?\d+\)|None) stderr_bytes=\d+ elapsed_ms=\d+|worker reply: json=(?:true|false) stdout_bytes=\d+ elapsed_ms=\d+)$/u.test(line));
          console.error(JSON.stringify({ reconcileReplyMs: Math.round(performance.now() - started), worker }));
        }
        if (scenario?.startsWith("valid-")) {
          assert.match(JSON.stringify(result), binary === undefined ? /MISSING_PLANNED_EDIT/ : /UNSUPPORTED/);
          console.log(JSON.stringify({ validOutOfPreview: true }));
        } else {
          if (dirtyEdit) {
            assert.equal(result.isError, undefined);
            const report = result.structuredContent as { terminalStatus: string; observedHunkIds: string[] };
            assert.equal(report.terminalStatus, "REALIZED");
            assert.equal(report.observedHunkIds.length, 1);
          } else {
            const expected = scenario === "missing-workspace" ? /CONFIG_NOT_FOUND/ : /MISSING_PLANNED_EDIT/;
            assert.match(JSON.stringify(result), expected);
          }
          console.log(JSON.stringify(result));
        }
        if (scenario?.startsWith("valid-")) {
          const afterFirst = await client.callTool({ name: "semctx_control_status", arguments: { repositoryRoot: first } });
          assert.match(JSON.stringify(afterFirst), /REPOSITORY_ROOT_MISMATCH/);
          console.log(JSON.stringify(afterFirst));
        }
        if (scenario === "mismatch-after-pin") {
          const mismatched = await client.callTool({ name: reconcileTool, arguments: { repositoryRoot: first, input } });
          assert.match(JSON.stringify(mismatched), /REPOSITORY_ROOT_MISMATCH/);
          console.log(JSON.stringify(mismatched));
        }
        assert.equal(readdirSync(first).length, 0);
      }

    }
  } finally {
    if (!cli) await client.close();
    assert.deepEqual(snapshot(), before);
  }
} finally { rmSync(scratch, { recursive: true, force: true }); }
