import { Database } from "bun:sqlite";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { isAbsolute, join } from "node:path";
import { serializeControlReport } from "../../../packages/control-model/src/canonical";
import { canonicalJson, digestCanonical } from "../../../packages/plane-a-internal/src/index";

const [native, seed, ...extra] = process.argv.slice(2);
assert(extra.length === 0 && (seed === undefined || seed === "--native-seed"));
assert(native !== undefined && isAbsolute(native), "expected the absolute path to the installed native CLI");
assert(process.platform !== "win32");
const temporary = mkdtempSync(join(tmpdir(), "semctx-prior-python-record-"));
const root = join(temporary, "repository");
const workspace = join(root, ".semctx");
const databasePath = join(workspace, "semctx.db");
const statePath = join(workspace, "verification-state.json");
const cli = [process.execPath, join(import.meta.dir, "../../../apps/cli/src/index.ts")];
const gitOnlyPath = join(temporary, "git-bin");
const gitEnv = Object.fromEntries(
  Object.entries(process.env).filter(([key]) => !/^(?:GIT$|GIT_|GCM_)/iu.test(key)),
);
gitEnv["GIT_CONFIG_GLOBAL"] = join(temporary, "gitconfig");
gitEnv["GIT_CONFIG_NOSYSTEM"] = "1";

function call(command: string[], env: Record<string, string | undefined>, code: number) {
  const result = Bun.spawnSync(command, { cwd: root, env, timeout: 30_000 });
  const stdout = result.stdout.toString();
  const stderr = result.stderr.toString();
  assert.equal(result.exitCode, code, `${command.slice(1).join(" ")}\n${stderr}${stdout}`);
  return { stdout, stderr };
}

function runNative(args: string[], code = 0) {
  return call([native!, ...args], { PATH: gitOnlyPath, NO_COLOR: "1" }, code);
}

function reference(args: string[], code = 0) {
  return call([...cli, ...args], gitEnv, code);
}

function object(value: unknown): Record<string, unknown> {
  assert(value !== null && typeof value === "object" && !Array.isArray(value));
  return value as Record<string, unknown>;
}

function jsonObject(text: string) {
  return object(JSON.parse(text));
}

function compare(actual: unknown, expected: unknown) {
  assert.equal(canonicalJson(actual), canonicalJson(expected));
}

function readDatabase() {
  const database = new Database(databasePath, { readonly: true });
  try {
    assert.equal(database.query<{ integrity_check: string }, []>("PRAGMA integrity_check").get()?.integrity_check, "ok");
    const metadata = Object.fromEntries(database.query<{ key: string; value: string }, []>("SELECT key,value FROM meta ORDER BY key").all()
      .map(({ key, value }) => [key, key.endsWith("_v1") ? jsonObject(value) : value]));
    const schema = database.query("SELECT name,type,tbl_name,sql FROM sqlite_schema ORDER BY name").all();
    const rows = Object.fromEntries(["nodes", "edges", "evidence", "claims", "task_frames", "context_packs"].map((table) => [
      table, database.query<Record<string, unknown>, []>(`SELECT * FROM ${table} ORDER BY id`).all().map((row) =>
        Object.fromEntries(Object.entries(row).map(([field, value]) => {
          if (typeof value !== "string" || !["tags", "metadata", "evidence"].includes(field)) return [field, value];
          const json: unknown = JSON.parse(value);
          return [field, json];
        }))),
    ]));
    return { metadata, schema, rows };
  } finally {
    database.close();
  }
}

function evidence() {
  const bytes = readFileSync(statePath, "utf8");
  const state = jsonObject(bytes);
  const clock = state["recordedAt"];
  assert.equal(state["version"], 3);
  assert.equal(state["verdict"], "PASS");
  assert(typeof clock === "string" && /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z$/u.test(clock));
  return { bytes, state, clock };
}

function sameEvidence(nativeEvidence: ReturnType<typeof evidence>, bunEvidence: ReturnType<typeof evidence>) {
  bunEvidence.state["recordedAt"] = nativeEvidence.clock;
  assert.equal(nativeEvidence.bytes, JSON.stringify(bunEvidence.state, null, 2) + "\n");
}

function sameRecoveryAtClock(report: Record<string, unknown>, database: ReturnType<typeof readDatabase>, clock: string) {
  const plane = object(database.metadata["plane_a_index_snapshot_v1"]);
  const control = object(database.metadata["control_index_snapshot_v1"]);
  plane["capturedAt"] = clock;
  const planeHash = digestCanonical(plane);
  control["capturedAt"] = clock;
  control["planeAIndexSnapshotHash"] = planeHash;
  database.metadata["indexed_at"] = clock;
  const seal = object(report["freshnessSeal"]);
  seal["indexedAt"] = clock;
  seal["planeAIndexSnapshotHash"] = planeHash;
  seal["indexedPlaneAIndexSnapshotHash"] = planeHash;
  delete seal["sealHash"];
  seal["sealHash"] = "sha256:" + createHash("sha256")
    .update("semctx:control-freshness-seal:v1\0").update(serializeControlReport(seal)).digest("hex");
}

function readback() {
  const database = readFileSync(databasePath);
  const baseline = readFileSync(statePath);
  for (const [command, code] of [[["status"], 0], [["index-health"], 2], [["verify", "diff"], 0]] as const) {
    const args = [...command, "--json"];
    compare(jsonObject(runNative(args, code).stdout), jsonObject(reference(args, code).stdout));
  }
  assert.deepEqual(readFileSync(databasePath), database);
  assert.deepEqual(readFileSync(statePath), baseline);
}


try {
  mkdirSync(workspace, { recursive: true });
  mkdirSync(gitOnlyPath);
  const gitExecutable = Bun.which("git");
  assert(gitExecutable);
  symlinkSync(gitExecutable, join(gitOnlyPath, "git"));
  assert.deepEqual(readdirSync(gitOnlyPath), ["git"]);
  const git = ["git", "-c", `core.hooksPath=${temporary}`];
  const commit = (subject: string) => {
    call([...git, "-c", "user.email=fixture@example.test", "-c", "user.name=Fixture", "commit", "-qm", subject], gitEnv, 0);
  };
  call([...git, "init", "-q", "-b", "main"], gitEnv, 0);
  writeFileSync(join(workspace, "config.json"), JSON.stringify({
    version: 2, selectionMode: "globs-v1", languages: { python: "on" },
    include: ["**/*.py"], exclude: [], docsDirs: [], migrationsDirs: [], testGlobs: [],
    semanticProvider: "none", blockingRules: [],
  }));
  writeFileSync(join(root, ".gitignore"), ".semctx/\n");
  const file = join(root, "fixture.py");
  const initialSource = "from external import *\ndef existing(): return 1\n";
  writeFileSync(file, initialSource);
  call([...git, "add", "-f", ".gitignore", "fixture.py"], gitEnv, 0);
  commit("seed");

  const recover = ["index", "--record", "--json"];
  if (seed === "--native-seed") runNative(recover);
  else reference(recover);
  const task = jsonObject(reference(["task", "create", "--text", "Investigate the existing function", "--json"]).stdout);
  const id = task["id"];
  assert(typeof id === "string");
  reference(["context", "prepare", id, "--json"]);
  const packDirectory = join(workspace, "context-packs");
  const packs = () => Object.fromEntries(readdirSync(packDirectory).sort()
    .map(name => [name, readFileSync(join(packDirectory, name))]));
  const priorPacks = packs();
  assert.equal(Object.keys(priorPacks).length, 2);
  const priorRows = readDatabase();
  assert.equal(priorRows.rows["task_frames"]?.length, 1);
  assert.equal(priorRows.rows["context_packs"]?.length, 1);
  const priorBaseline = evidence().bytes;
  const priorDatabase = readFileSync(databasePath);

  const addedSource = initialSource + "def added(): return existing()\n";
  writeFileSync(file, addedSource);
  call([...git, "add", "fixture.py"], gitEnv, 0);
  commit("add helper");

  const stale = jsonObject(reference(["status", "--json"], 3).stdout);
  assert.deepEqual(stale["reasons"], ["SEMANTIC_LIFECYCLE_INVALID"]);
  reference(["index", "--json"]);
  const reindexedDatabase = readFileSync(databasePath);
  assert.notDeepEqual(reindexedDatabase, priorDatabase);
  assert.equal(readFileSync(statePath, "utf8"), priorBaseline);
  for (const args of [
    ["status", "--json"], ["status"], ["index-health", "--json"],
    ["index-health"], ["index-health", "--json", "--summary"],
  ]) {
    assert.deepEqual(runNative(args, 3), reference(args, 3));
    assert.deepEqual(readFileSync(databasePath), reindexedDatabase);
    assert.equal(readFileSync(statePath, "utf8"), priorBaseline);
  }
  const health = jsonObject(runNative(["index-health", "--json"], 3).stdout);
  assert.equal(object(health["binding"])["status"], "valid");
  assert.equal(object(health["coverage"])["status"], "insufficient");
  assert.deepEqual(health["reasonSummary"], ["CURRENT_STATE_UNSEALED", "NEGATIVE_COMPLETENESS_MISSING"]);
  const forged = { ...jsonObject(priorBaseline), analyzedSourceHash: `sha256:${"f".repeat(64)}` };
  const forgedBytes = JSON.stringify(forged);
  writeFileSync(statePath, forgedBytes);
  assert.equal(runNative(["status", "--json"], 2).stdout, "");
  assert.equal(readFileSync(statePath, "utf8"), forgedBytes);
  assert.deepEqual(readFileSync(databasePath), reindexedDatabase);
  writeFileSync(databasePath, priorDatabase);
  writeFileSync(statePath, priorBaseline);

  const bunIndex = jsonObject(reference(recover).stdout);
  const bunEvidence = evidence();
  const bunDatabase = readDatabase();
  const historical = jsonObject(reference(["verify", "diff", "--base", "HEAD^", "--json"]).stdout);
  assert.equal(historical["verdict"], "WARN");
  assert.deepEqual(historical["changedFiles"], ["fixture.py"]);

  writeFileSync(databasePath, priorDatabase);
  writeFileSync(statePath, priorBaseline);
  const nativeIndex = jsonObject(runNative(recover).stdout);
  const nativeEvidence = evidence();
  const nativeDatabase = readDatabase();
  const verification = object(object(nativeIndex["verification"])["report"]);
  assert.equal(verification["verdict"], "PASS");
  assert.deepEqual(verification["changedFiles"], []);
  assert.equal(object(nativeIndex["freshnessSeal"])["indexedAt"], nativeEvidence.clock);
  sameEvidence(nativeEvidence, bunEvidence);
  sameRecoveryAtClock(bunIndex, bunDatabase, nativeEvidence.clock);
  compare(nativeIndex, bunIndex);
  compare(nativeDatabase, bunDatabase);
  assert.deepEqual(nativeDatabase.rows["task_frames"], priorRows.rows["task_frames"]);
  assert.deepEqual(nativeDatabase.rows["context_packs"], priorRows.rows["context_packs"]);
  assert.deepEqual(packs(), priorPacks);
  readback();

  const recordedDatabase = readFileSync(databasePath);
  const normalizeHuman = (output: { stdout: string; stderr: string }) => ({
    stdout: output.stdout.replace(/seal sha256:[0-9a-f]{64}/gu, "seal <digest>"),
    stderr: output.stderr,
  });
  writeFileSync(databasePath, priorDatabase);
  writeFileSync(statePath, priorBaseline);
  const bunHuman = reference(["index", "--record"]);
  const bunHumanEvidence = evidence();
  writeFileSync(databasePath, priorDatabase);
  writeFileSync(statePath, priorBaseline);
  const nativeHuman = runNative(["index", "--record"]);
  assert.deepEqual(normalizeHuman(nativeHuman), normalizeHuman(bunHuman));
  sameEvidence(evidence(), bunHumanEvidence);
  assert.deepEqual(packs(), priorPacks);
  writeFileSync(databasePath, recordedDatabase);
  writeFileSync(statePath, nativeEvidence.bytes);

  assert.match(runNative(recover, 1).stderr, /first Python index requires workspace containing only config/u);
  assert.deepEqual(readFileSync(databasePath), recordedDatabase);
  assert.equal(readFileSync(statePath, "utf8"), nativeEvidence.bytes);

  writeFileSync(file, addedSource.replace("return 1", "return 2"));
  call([...git, "add", "fixture.py"], gitEnv, 0);
  commit("change existing computation");
  assert.match(runNative(recover, 1).stderr, /PYTHON_INDEX_PREVIEW_REFUSED/u);
  assert.deepEqual(readFileSync(databasePath), recordedDatabase);
  assert.equal(readFileSync(statePath, "utf8"), nativeEvidence.bytes);
  assert.deepEqual(packs(), priorPacks);
  call([...git, "switch", "-q", "-c", "unrelated", "HEAD~2"], gitEnv, 0);
  writeFileSync(file, initialSource + "def alternative(): return existing()\n");
  call([...git, "add", "fixture.py"], gitEnv, 0);
  commit("add sibling helper");
  assert.match(runNative(recover, 1).stderr, /PYTHON_INDEX_PREVIEW_REFUSED.*recorded immediate single parent/u);
  assert.deepEqual(readFileSync(databasePath), recordedDatabase);
  assert.equal(readFileSync(statePath, "utf8"), nativeEvidence.bytes);
  assert.deepEqual(packs(), priorPacks);
} finally {
  rmSync(temporary, { recursive: true, force: true });
}
