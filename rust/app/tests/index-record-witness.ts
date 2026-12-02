import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import {
  copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync,
  renameSync, rmSync, symlinkSync, writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { recoverIndexEvidenceAsync } from "../../../packages/app-services/src/index-recovery";

const binaryArgument = process.argv[2];
assert.ok(binaryArgument, "expected path to the native-only semctx binary");
const binary = resolve(binaryArgument);
const gitPath = Bun.which("git");
assert.ok(gitPath, "Git is required for the fixtures");
const git: string = gitPath;
const originalCli = fileURLToPath(new URL("../../../apps/cli/src/index.ts", import.meta.url));
const migration = "CREATE TABLE account (id integer);\n-- @constraint account-unique: Each café account is unique.\n";

function readIndex(path: string) {
  const db = new Database(path, { readonly: true });
  try {
    return {
      metadata: db.query("SELECT key,value FROM meta ORDER BY key").all(),
      nodes: db.query("SELECT * FROM nodes ORDER BY id").all(),
      edges: db.query("SELECT * FROM edges ORDER BY id").all(),
      evidence: db.query("SELECT * FROM evidence ORDER BY id").all(),
      claims: db.query("SELECT * FROM claims ORDER BY id").all(),
      journalMode: db.query("PRAGMA journal_mode").get(),
    };
  } finally {
    db.close();
  }
}

function frequencies(entries: readonly { kind: string }[]) {
  const counts = new Map<string, number>();
  for (const { kind } of entries) counts.set(kind, (counts.get(kind) ?? 0) + 1);
  return Object.fromEntries(counts);
}

for (const initialized of [false, true]) {
  const temporary = realpathSync(mkdtempSync(join(tmpdir(), "semctx-native-index-record-")));
  const root = join(temporary, "fixture repository");
  const schema = join(root, "migrations", "schema.sql");
  const database = join(root, ".semctx", "semctx.db");
  const state = join(root, ".semctx", "verification-state.json");
  const pristine = join(temporary, "pristine.db");
  const executableDirectory: string = process.platform === "win32" ? dirname(git) : join(temporary, "bin");
  try {
    mkdirSync(dirname(schema), { recursive: true });
    writeFileSync(schema, migration);
    writeFileSync(join(root, ".gitignore"), ".semctx/\n");
    if (process.platform !== "win32") {
      mkdirSync(executableDirectory);
      symlinkSync(git, join(executableDirectory, "git"));
    }
    assert.ok(Bun.which("git", { PATH: executableDirectory }));
    assert.equal(Bun.which("bun", { PATH: executableDirectory }), null);

    function runGit(...args: string[]) {
      const result = Bun.spawnSync([git, ...args], { cwd: root, stdout: "pipe", stderr: "pipe" });
      assert.equal(result.exitCode, 0, result.stderr.toString());
    }
    function nativeRun(...flags: string[]) {
      return Bun.spawnSync([binary, "index", "--root", root, ...flags], {
        cwd: temporary, env: { ...process.env, PATH: executableDirectory },
        stdout: "pipe", stderr: "pipe", timeout: 30_000,
      });
    }
    const native = (...flags: string[]) => nativeRun("--record", ...flags);
    function assertUntouched() {
      assert.equal(existsSync(state), false);
      assert.equal(existsSync(database), initialized);
      if (initialized) assert.deepEqual(readFileSync(database), readFileSync(pristine));
    }

    runGit("init", "-q");
    runGit("config", "core.autocrlf", "false");
    runGit("add", ".gitignore", "migrations/schema.sql");
    runGit("-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "-qm", "schema");
    const init = Bun.spawnSync([process.execPath, originalCli, "init", "--json", "--root", root], {
      cwd: root, stdout: "pipe", stderr: "pipe",
    });
    assert.equal(init.exitCode, 0, init.stderr.toString());
    runGit("add", ".gitignore");
    runGit("-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "commit", "--allow-empty", "-qm", "initialize");
    if (initialized) copyFileSync(database, pristine);
    else rmSync(database);

    writeFileSync(schema, migration + "-- staged\n");
    runGit("add", "--", "migrations/schema.sql");
    assert.notEqual(native("--json").exitCode, 0);
    assertUntouched();
    runGit("restore", "--staged", "--", "migrations/schema.sql");
    writeFileSync(schema, migration);

    runGit("update-index", "--assume-unchanged", "migrations/schema.sql");
    writeFileSync(schema, migration + "-- hidden\n");
    assert.notEqual(native("--json").exitCode, 0);
    assertUntouched();
    await assert.rejects(recoverIndexEvidenceAsync(root, "2026-01-01T00:00:00.000Z", 1), /tracked bytes hidden/);
    assertUntouched();
    writeFileSync(schema, migration);
    runGit("update-index", "--no-assume-unchanged", "migrations/schema.sql");

    writeFileSync(join(root, "untracked.sql"), migration);
    assert.notEqual(native("--json").exitCode, 0);
    assertUntouched();
    await assert.rejects(recoverIndexEvidenceAsync(root, "2026-01-01T00:00:00.000Z", 1), /non-ignored untracked files/);
    assertUntouched();
    rmSync(join(root, "untracked.sql"));

    const contextPacks = join(root, ".semctx", "context-packs");
    rmSync(contextPacks, { recursive: true });
    writeFileSync(contextPacks, "unexpected file");
    assert.notEqual(native("--json").exitCode, 0);
    assertUntouched();
    await assert.rejects(recoverIndexEvidenceAsync(root, "2026-01-01T00:00:00.000Z", 1), /workspace.*director/i);
    assertUntouched();
    assert.equal(readFileSync(contextPacks, "utf8"), "unexpected file");
    rmSync(contextPacks);
    mkdirSync(contextPacks);

    const result = native("--json");
    assert.equal(result.exitCode, 0, result.stderr.toString());
    assert.equal(result.stderr.toString(), "");
    const payload = JSON.parse(result.stdout.toString());
    const capturedAt: unknown = payload.freshnessSeal.indexedAt;
    assert.equal(typeof capturedAt, "string");
    assert.ok(typeof capturedAt === "string" && Number.isFinite(Date.parse(capturedAt)));
    const nativeIndex = readIndex(database);
    const nativeState = readFileSync(state, "utf8");
    assert.equal(existsSync(database + "-shm"), false);
    assert.equal(existsSync(database + "-wal"), false);

    renameSync(state, join(temporary, "native-state.json"));
    renameSync(database, join(temporary, "native.db"));
    if (initialized) copyFileSync(pristine, database);
    const { index, verification } = await recoverIndexEvidenceAsync(root, capturedAt, 1);
    const { graph, evidence, unresolvedReferences } = index.analysis;
    assert.deepEqual(payload, {
      indexed: true,
      nodes: graph.nodes.length,
      edges: graph.edges.length,
      evidence: evidence.length,
      claims: index.claims.length,
      nodeKinds: frequencies(graph.nodes),
      claimKinds: frequencies(index.claims),
      unresolvedReferences,
      freshnessSeal: index.freshnessSeal,
      parallelism: index.parallelism,
      verification: { recorded: true, report: verification.report },
    });
    assert.deepEqual(readIndex(database), nativeIndex);
    assert.equal(readFileSync(state, "utf8"), nativeState);
    if (process.platform !== "win32") {
      const previousIndex = join(temporary, "previous.db");
      copyFileSync(database, previousIndex);
      writeFileSync(schema, migration.replace("id integer", "id integer, balance integer"));
      const dirtyResult = native("--json");
      assert.equal(dirtyResult.exitCode, 0, dirtyResult.stderr.toString());
      const dirtyPayload = JSON.parse(dirtyResult.stdout.toString());
      assert.deepEqual(dirtyPayload.verification.report.changedFiles, ["migrations/schema.sql"]);
      assert.notEqual(dirtyPayload.freshnessSeal.workingDiffHash, payload.freshnessSeal.workingDiffHash);
      const dirtyState = readFileSync(state, "utf8");
      const dirtyIndex = readIndex(database);
      writeFileSync(state, nativeState);
      copyFileSync(previousIndex, database);
      const recovery = await recoverIndexEvidenceAsync(root, dirtyPayload.freshnessSeal.indexedAt, 1);
      assert.deepEqual(dirtyPayload.verification.report, recovery.verification.report);
      assert.deepEqual(dirtyPayload.freshnessSeal, recovery.index.freshnessSeal);
      assert.equal(readFileSync(state, "utf8"), dirtyState);
      assert.deepEqual(readIndex(database), dirtyIndex);
      writeFileSync(schema, migration);
    }
    if (initialized) {
      rmSync(state);
      copyFileSync(pristine, database);
      const text = native();
      assert.equal(text.exitCode, 0, text.stderr.toString());
      assert.equal(text.stderr.toString(), "");
      assert.match(text.stdout.toString(), /Recovery verification\s+verdict: PASS/);
      assert.match(text.stdout.toString(), /evidence recorded — no blocking violations/);
      assert.equal(JSON.parse(readFileSync(state, "utf8")).verdict, "PASS");

      const currentState = readFileSync(state);
      writeFileSync(schema, migration + "-- changed tracked source\n");
      const plain = nativeRun("--json");
      assert.equal(plain.exitCode, 0, plain.stderr.toString());
      assert.match(plain.stderr.toString(), /stale verification baseline was preserved/);
      const plainPayload = JSON.parse(plain.stdout.toString());
      assert.equal(plainPayload.indexed, true);
      assert.equal(plainPayload.verification, undefined);
      assert.deepEqual(readFileSync(state), currentState);
    }
    console.log(JSON.stringify({ initialized, verdict: verification.report.verdict, metadata: nativeIndex.metadata.length }));
  } finally {
    rmSync(temporary, { recursive: true, force: true });
  }
}
