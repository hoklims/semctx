import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { recoverIndexEvidenceAsync } from "../../../packages/app-services/src/index-recovery";
import defaultConfig from "../../../packages/core/src/config-defaults-v1.json";

const [binary, ...extra] = process.argv.slice(2);
assert(binary && extra.length === 0, "expected path to the native-only semctx binary");
assert.notEqual(process.platform, "win32");
assert.equal(Bun.version, "1.4.3");
const git = Bun.which("git");
assert(git, "Git is required for the fixture");

const temporary = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-sql-v2-first-record-")));
const root = join(temporary, "sql fixture");
const workspace = join(root, ".semctx");
const database = join(workspace, "semctx.db");
const state = join(workspace, "verification-state.json");
const gitOnly = join(temporary, "bin");

function readIndex(path: string) {
  const db = new Database(path, { readonly: true });
  try {
    assert.deepEqual(db.query("PRAGMA integrity_check").get(), { integrity_check: "ok" });
    return {
      schema: db.query("SELECT * FROM sqlite_schema ORDER BY type, name").all(),
      metadata: db.query("SELECT key,value FROM meta ORDER BY key").all(),
      nodes: db.query("SELECT * FROM nodes ORDER BY id").all(),
      edges: db.query("SELECT * FROM edges ORDER BY id").all(),
      evidence: db.query("SELECT * FROM evidence ORDER BY id").all(),
      claims: db.query("SELECT * FROM claims ORDER BY id").all(),
      taskFrames: db.query("SELECT * FROM task_frames ORDER BY id").all(),
      contextPacks: db.query("SELECT * FROM context_packs ORDER BY id").all(),
    };
  } finally {
    db.close();
  }
}

function counts(rows: readonly { kind: string }[]) {
  const result = new Map<string, number>();
  for (const { kind } of rows) result.set(kind, (result.get(kind) ?? 0) + 1);
  return Object.fromEntries(result);
}
try {
  for (const name of Object.keys(process.env)) {
    if (/^(?:GIT$|GIT_|GCM_)/iu.test(name)) delete process.env[name];
  }
  const gitConfig = join(temporary, "gitconfig");
  writeFileSync(gitConfig, "");
  Object.assign(process.env, { GIT_CONFIG_GLOBAL: gitConfig, GIT_CONFIG_NOSYSTEM: "1", GIT_OPTIONAL_LOCKS: "0" });

  function runGit(...args: string[]) {
    const result = Bun.spawnSync([git!, "-c", "maintenance.auto=false", ...args], { cwd: root, stdout: "pipe", stderr: "pipe" });
    assert.equal(result.exitCode, 0, result.stderr.toString());
    return result.stdout.toString();
  }

  mkdirSync(join(root, "migrations"), { recursive: true });
  mkdirSync(join(root, "docs"));
  mkdirSync(workspace);
  mkdirSync(gitOnly);
  symlinkSync(git, join(gitOnly, "git"));
  assert.deepEqual(readdirSync(gitOnly), ["git"]);
  assert.equal(Bun.which("bun", { PATH: gitOnly }), null);
  const migration = "migrations/schema.sql";
  writeFileSync(join(root, migration), "CREATE TABLE account (id integer);\n-- @constraint account-unique: Each café account is unique.\n");
  writeFileSync(join(root, "docs", "guide.md"), "# Excluded guide\n");
  runGit("init", "--template=", "-q");
  runGit("config", "core.autocrlf", "false");
  mkdirSync(join(root, ".git", "hooks"));
  mkdirSync(join(root, ".git", "info"), { recursive: true });
  writeFileSync(join(root, ".git", "info", "exclude"), "/.semctx/\n");
  runGit("add", "--", migration, "docs/guide.md");
  runGit("-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "schema");
  writeFileSync(join(workspace, "config.json"), JSON.stringify({
    ...defaultConfig, version: 2, selectionMode: "globs-v1", include: [migration], docsDirs: [],
    languages: { typescript: "off", python: "off", markdown: "off", sql: "on" },
  }));
  assert.equal(runGit("--no-optional-locks", "status", "--porcelain"), "");
  assert(!existsSync(database) && !existsSync(state));

  const start = Date.now();
  const native = Bun.spawnSync([resolve(binary), "index", "--record", "--json", "--root", root, "--sql-v2-first-record-preview"], {
    cwd: temporary, env: { ...process.env, PATH: gitOnly }, stdout: "pipe", stderr: "pipe", timeout: 30_000,
  });
  const end = Date.now();
  assert.equal(native.exitCode, 0, native.stderr.toString());
  assert.equal(native.stderr.toString(), "");
  const payload = JSON.parse(native.stdout.toString());
  const capturedAt: string = payload.freshnessSeal.indexedAt;
  assert(start <= Date.parse(capturedAt) && Date.parse(capturedAt) <= end);
  assert.deepEqual(readdirSync(workspace).sort(), ["config.json", "semctx.db", "verification-state.json"]);
  const nativeState = readFileSync(state, "utf8");
  assert.equal(JSON.parse(nativeState).version, 3);
  assert.equal(JSON.parse(nativeState).verdict, "PASS");
  const nativeIndex = readIndex(database);
  assert.equal(nativeIndex.metadata.length, 10);
  renameSync(database, join(temporary, "native.db"));
  renameSync(state, join(temporary, "native-state.json"));

  const { index, verification } = await recoverIndexEvidenceAsync(root, capturedAt, 1);
  const { graph, evidence, unresolvedReferences } = index.analysis;
  assert.equal(verification.report.verdict, "PASS");
  assert.deepEqual(counts(graph.nodes), { migration: 1, invariant: 1, repository: 1 });
  assert.deepEqual(payload, {
    indexed: true, nodes: graph.nodes.length, edges: graph.edges.length, evidence: evidence.length,
    claims: index.claims.length, nodeKinds: counts(graph.nodes), claimKinds: counts(index.claims),
    unresolvedReferences, freshnessSeal: index.freshnessSeal, parallelism: index.parallelism,
    verification: { recorded: true, report: verification.report },
  });
  assert.deepEqual(readIndex(database), nativeIndex);
  assert.equal(readFileSync(state, "utf8"), nativeState);
  assert.equal(runGit("--no-optional-locks", "status", "--porcelain"), "");
  console.log(JSON.stringify({ verdict: verification.report.verdict, metadata: nativeIndex.metadata.length }));
} finally {
  rmSync(temporary, { recursive: true, force: true });
}
