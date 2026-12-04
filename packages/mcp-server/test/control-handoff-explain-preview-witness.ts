import { Client } from "@modelcontextprotocol/client";
import { StdioClientTransport } from "@modelcontextprotocol/client/stdio";
import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import { lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join } from "node:path";
import { captureControlHandoffV2, indexRepository } from "@semantic-context/app-services";
import type { TaskFrame } from "@semantic-context/core";
import { initWorkspace, openStore } from "@semantic-context/repository-store";
import { newChangeContract, writeChangeFile, writeKindFile } from "@semantic-context/semantic-engine";
import { buildPlanningBundle } from "../../app-services/src/reconciliation-index";

const [era, scenario] = process.argv.slice(2);
const binary = process.env.SEMCTX_HANDOFF_EXPLAIN_NATIVE;
const fixed = process.env.SEMCTX_HANDOFF_EXPLAIN_FIXTURE;
if (fixed !== undefined) mkdirSync(fixed);
const scratch = realpathSync.native(fixed ?? mkdtempSync(join(tmpdir(), "semctx-handoff-preview-")));
const root = join(scratch, "repository");
for (const name of Object.keys(process.env)) {
  if (name.startsWith("GIT_") || name.startsWith("GCM_")) delete process.env[name];
}
const gitConfig = join(scratch, "gitconfig");
writeFileSync(gitConfig, "");
process.env.GIT_CONFIG_GLOBAL = gitConfig;
process.env.GIT_CONFIG_NOSYSTEM = "1";
const path = "src/value.sql";
const tool = "semctx_control_handoff_explain";

function snapshot(directory: string, exclude?: ReadonlySet<string>): unknown[] {
  return readdirSync(directory).sort().flatMap((name): unknown[] => {
    const child = join(directory, name);
    if (exclude?.has(child)) return [];
    if (name === ".git") return [[name, readFileSync(join(child, "index")).toString("base64")]];
    const stat = lstatSync(child);
    if (stat.isDirectory()) return [[name, snapshot(child, exclude)]];
    return [[name, stat.isFile() ? readFileSync(child).toString("base64") : stat.mode]];
  });
}

function capsule(): string {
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
  writeFileSync(join(root, path), "CREATE TABLE account (id integer);\n");
  writeFileSync(join(root, ".gitignore"), ".semctx/\n");
  run("init", "-q");
  if (process.platform === "win32") run("config", "core.autocrlf", "false");
  initWorkspace(root);
  writeChangeFile(root, newChangeContract({
    id: "change.fixture", statement: "Adjust SQL identity", lifecycle: "draft",
  }));
  writeKindFile(root, "goal", [{
    id: "goal.fixture", kind: "goal", statement: "Keep account identity explicit",
    status: "declared", provenance: "author", sourceRefs: [], repositoryLinks: [], relations: [], tags: [],
    appliesAtLevel: 2,
  }]);
  run("add", "-f", ".gitignore", ".semctx/config.json", ".semctx/semantic", "src");
  run("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "workspace");
  assert.equal(run("status", "--porcelain", "--untracked-files=all"), "");
  indexRepository(root, "2026-03-04T05:06:07.000Z");
  const frame: TaskFrame = { id: "task.fixture", rawTask: "Adjust SQL identity", mode: "bugfix",
    capabilities: [], observedBehavior: [], expectedBehavior: [], boundedContexts: [], hardInvariants: [],
    softConstraints: [], acceptanceEvidence: [], nonGoals: [], riskSurfaces: [], hypotheses: [],
    createdAt: "2026-03-04T05:06:07.000Z" };
  const store = openStore(root);
  try { store.saveTaskFrame(frame); } finally { store.close(); }
  const planningBundle = buildPlanningBundle(root, {
    schemaVersion: 1, taskFrameId: frame.id, changeId: "change.fixture",
    rollbackDescription: "Restore the account definition",
    explicitDiscoveries: [{ coordinateId: `repo:mig:${path}`, repositoryPath: path,
      evidenceId: "discovery:account", evidenceProvenance: "test", scope: { kind: "file", path } }],
    semanticExpectations: [{ schemaVersion: 1, expectationId: "expectation.account",
      kind: scenario === "unsupported-artifact" ? "behavior" : "goal", level: 2, required: true, subjectId: "goal.fixture",
      statement: "Preserve account identity", acceptanceEvidenceIds: [] }],
    repositoryEditExpectations: [{ schemaVersion: 1, editId: "edit.account", kind: "modify", path,
      coordinateIds: [`repo:mig:${path}`], required: true, expectedLiftedExpectationIds: ["expectation.account"],
      acceptanceEvidenceIds: [] }],
  });
  const result = captureControlHandoffV2(root, { schemaVersion: 2, planningBundle,
    progress: { state: "not_started", currentCoordinateId: "semantic:goal.fixture" } });
  assert.equal(result.status, "CAPTURED", JSON.stringify(result));
  assert.ok(result.capsule);
  return result.capsule.capsuleHash;
}

let walWriter: Database | undefined;
try {
  const hash = capsule();
  const request = { schemaVersion: 1, capsuleHash: scenario === "missing" ? "sha256:" + "0".repeat(64) : hash };
  if (scenario === "dirty") writeFileSync(join(root, path), "CREATE TABLE account (id integer, label text);\n");
  if (scenario === "invalid-record") {
    const file = join(root, ".semctx/working/handoffs/v2", hash.slice(7) + ".json");
    writeFileSync(file, "{}");
  }
  const first = join(scratch, "first");
  mkdirSync(first);
  if (scenario === "wrong-repository") {
    const git = Bun.which("git");
    assert.ok(git);
    assert.equal(Bun.spawnSync([git, "init", "-q", first]).exitCode, 0);
    writeFileSync(join(first, "seed"), "");
    assert.equal(Bun.spawnSync([git, "add", "seed"], { cwd: first }).exitCode, 0);
    const relative = ".semctx/working/handoffs/v2";
    mkdirSync(join(first, relative), { recursive: true });
    const name = hash.slice(7) + ".json";
    writeFileSync(join(first, relative, name), readFileSync(join(root, relative, name)));
  }
  const windows = process.platform === "win32";
  const git = Bun.which("git");
  assert.ok(git);
  const candidatePath = windows ? dirname(git) : join(scratch, "bin");
  const environment: Record<string, string> = binary === undefined
    ? Object.fromEntries(Object.entries(process.env).filter((entry): entry is [string, string] => entry[1] !== undefined))
    : { PATH: candidatePath, GIT_CONFIG_GLOBAL: gitConfig, GIT_CONFIG_NOSYSTEM: "1" };
  if (windows) {
    for (const [key, value] of Object.entries(process.env)) {
      if (key.toUpperCase() === "SYSTEMROOT" && value !== undefined) environment.SystemRoot = value;
    }
    environment.GIT_OPTIONAL_LOCKS = "0";
  }
  delete environment.SEMCTX_ROOT;
  if (binary !== undefined && !windows) {
    mkdirSync(candidatePath);
    if (scenario !== "in-flight-drift") symlinkSync(realpathSync.native(git), join(candidatePath, "git"));
  }
  const preload = join(scratch, "drift-preload.ts");
  const source = join(root, path);
  const original = readFileSync(source);
  const late = "CREATE TABLE account (id integer, label text);\n";
  if (scenario === "in-flight-drift") {
    if (binary === undefined) {
      writeFileSync(preload, `
        import { writeFileSync } from "node:fs";
        globalThis[Symbol.for("@semantic-context/app-services/control-continuation-test-hook")] = () => {
          writeFileSync(${JSON.stringify(source)}, ${JSON.stringify(late)});
        };
      `);
    } else {
      const git = Bun.which("git");
      assert.ok(git);
      environment.SEMCTX_DRIFT_REAL_GIT = git;
      environment.SEMCTX_DRIFT_TARGET = source;
      environment.SEMCTX_DRIFT_COUNTER = join(scratch, "drift-counter");
      writeFileSync(join(candidatePath, "git"), `#!/bin/sh
case " $* " in
  *" --no-lazy-fetch "*" for-each-ref --count=1 --format=%(refname) refs/replace/ "*)
    count=0
    if test -f "$SEMCTX_DRIFT_COUNTER"; then read -r count < "$SEMCTX_DRIFT_COUNTER"; fi
    count=$((count + 1))
    printf '%s\n' "$count" > "$SEMCTX_DRIFT_COUNTER"
    if test "$count" = 2; then
      printf '%s\n' 'CREATE TABLE account (id integer, label text);' > "$SEMCTX_DRIFT_TARGET"
    fi
    ;;
esac
exec "$SEMCTX_DRIFT_REAL_GIT" "$@"
`, { mode: 0o755 });
    }
  }
  if (binary !== undefined) {
    if (!windows) assert.deepEqual(readdirSync(candidatePath), ["git"]);
    assert.equal(Bun.which("bun", { PATH: candidatePath }), null);
  }
  const database = join(root, ".semctx", "semctx.db");
  const sqlitePaths = [database, database + "-wal", database + "-shm"];
  const durableSnapshot = () => [snapshot(first), snapshot(root, new Set(sqlitePaths.slice(1)))];
  let durableBefore: unknown[] | undefined;
  if (scenario === "live-wal") {
    assert.ok(binary, "Live WAL refusal is a native checkpointed-reader check");
    const configure = new Database(database);
    try { configure.exec("PRAGMA journal_mode = WAL;"); } finally { configure.close(); }
    durableBefore = durableSnapshot();
    walWriter = new Database(database);
    walWriter.exec("BEGIN IMMEDIATE; UPDATE meta SET value = 'temporary' WHERE key = 'indexed_at';");
    assert.ok(walWriter.inTransaction);
    for (const suffix of ["-wal", "-shm"]) {
      assert.ok(lstatSync(join(root, ".semctx", `semctx.db${suffix}`)).isFile());
    }
  }
  const snapshots = () => {
    if (!walWriter) return [snapshot(first), snapshot(root)];
    const entries = sqlitePaths.map((path) => {
      const entry = lstatSync(path, { bigint: true });
      assert.ok(entry.isFile());
      return [entry.dev, entry.ino, entry.mode, entry.size, entry.mtimeMs];
    });
    return {
      transactionOpen: walWriter.inTransaction,
      database: walWriter.serialize(),
      entries,
      otherFiles: [snapshot(first), snapshot(root, new Set(sqlitePaths))],
    };
  };
  const before = snapshots();
  const mode = era === "modern" ? { pin: "2026-07-28" as const } : "legacy" as const;
  const client = new Client({ name: "target-fixture", version: "0.1.0" },
    { versionNegotiation: { mode, probe: { timeoutMs: 10_000 } } });
  try {
    await client.connect(new StdioClientTransport({
      command: binary ?? process.execPath,
      args: binary === undefined
        ? [...(scenario === "in-flight-drift" ? ["--preload", preload] : []), join(import.meta.dir, "../src/index.ts")]
        : basename(binary) === (process.platform === "win32" ? "semctx-mcp.exe" : "semctx-mcp") ? [] : ["--semctx-mcp-native-preview"],
      cwd: root, stderr: "pipe", env: environment,
    }));
    if (scenario === "catalogue") {
      console.log(JSON.stringify((await client.listTools()).tools.filter((entry: { name: string }) => entry.name === tool)));
    } else {
      if (scenario === "invalid-before-root") {
        const invalid = await client.callTool({ name: tool, arguments: {
          repositoryRoot: first, request: { ...request, invalidMember: true },
        } });
        assert.match(JSON.stringify(invalid), /INVALID_ARGUMENTS/);
        console.log(JSON.stringify(invalid));
      }
      const result = await client.callTool({ name: tool, arguments: {
        repositoryRoot: scenario === "wrong-repository" ? first : root, request,
      } });
      if (scenario === "live-wal") {
        assert.equal(result.isError, true);
        assert.equal(result.structuredContent, undefined);
        assert.deepEqual(result.content, [{ type: "text", text: JSON.stringify({
          code: "UNSUPPORTED", error: "Operation is unsupported",
        }) }]);
        assert.ok(walWriter?.inTransaction);
        console.log(JSON.stringify(result));
      } else if (scenario === "unsupported-artifact" && binary !== undefined) {
        assert.match(JSON.stringify(result), /UNSUPPORTED/);
        console.log(JSON.stringify(result));
      } else {
        assert.equal(result.isError, undefined);
        const text = JSON.stringify(result);
        const times = text.match(/\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z/g) ?? [];
        if (scenario !== "missing" && scenario !== "invalid-record" && scenario !== "wrong-repository") {
          assert.equal(times.length, 2);
          assert.equal(times[0], times[1]);
          assert.match(text, /NOT_EVALUATED/);
          assert.match(text, scenario === "dirty" ? /STALE/ : scenario === "in-flight-drift" ? /CURRENT_STATE_CHANGED/ : /FRESH/);
          console.log(text.replaceAll(times[0]!, "<capture-time>"));
        } else {
          assert.equal(times.length, 0);
          console.log(text);
        }
      }
    }
  } finally { await client.close(); }
  if (scenario === "in-flight-drift") {
    assert.equal(readFileSync(source, "utf8"), late);
    writeFileSync(source, original);
  }
  assert.deepEqual(snapshots(), before);
  if (walWriter) {
    walWriter.exec("ROLLBACK");
    walWriter.close();
    walWriter = undefined;
    assert.deepEqual(durableSnapshot(), durableBefore);
  }
} finally {
  try { walWriter?.close(); } finally { rmSync(scratch, { recursive: true, force: true }); }
}
