import { Database } from "bun:sqlite";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { isAbsolute, join } from "node:path";
import { serializeControlReport } from "../../../packages/control-model/src/canonical";
import { canonicalJson, digestCanonical } from "../../../packages/plane-a-internal/src/index";

const [native, recordingOption, ...extra] = process.argv.slice(2);
assert(extra.length === 0 && (recordingOption === undefined || recordingOption === "--first-record-enabled"));
const firstRecordEnabled = recordingOption === "--first-record-enabled";
assert(native !== undefined && isAbsolute(native), "expected an absolute path to the installed CLI");
assert(process.platform !== "win32", "the Python index preview requires Unix");
const temporary = mkdtempSync(join(tmpdir(), "semctx-python-index-preview-"));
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
const config = {
  version: 2, selectionMode: "globs-v1", languages: { python: "on" },
  include: ["**/*.py"], exclude: [], docsDirs: [], migrationsDirs: [], testGlobs: [],
  semanticProvider: "none", blockingRules: [],
};
const sources = {
  "consumer.py": "from src import service\ndef consume(): return service.service()\n",
  "src/__init__.py": "",
  "src/service.py": "def service(): return 1\n",
  "star.py": "from src.service import *\nfrom external import *\ndef retained(): return 1\n",
  "truncated.py": "def retained(): return 1\ndef broken(\n",
  "dynamic.py": "from importlib import import_module\nvalue = import_module('src.service')\ndef retained(): return 1\n",
  "sys_path.py": "import sys\nsys.path.append('src')\ndef retained(): return 1\n",
};
function reference(args: string[], code = 0): string {
  const result = Bun.spawnSync(args, { cwd: root, env: gitEnv });
  assert.equal(result.exitCode, code, result.stderr.toString() + result.stdout.toString());
  return result.stdout.toString();
}
function runNative(args: string[], code = 0) {
  const result = Bun.spawnSync([native!, ...args], { cwd: root, env: { PATH: gitOnlyPath, NO_COLOR: "1" } });
  assert.equal(result.exitCode, code, result.stderr.toString() + result.stdout.toString());
  return { stdout: result.stdout.toString(), stderr: result.stderr.toString() };
}
function record(value: unknown): Record<string, unknown> {
  assert(value !== null && typeof value === "object" && !Array.isArray(value));
  return value as Record<string, unknown>;
}
function jsonRecord(value: string) {
  return record(JSON.parse(value));
}
function compare(actual: unknown, expected: unknown, label: string) {
  assert.equal(canonicalJson(actual), canonicalJson(expected), label);
}
function stored() {
  const database = new Database(databasePath, { readonly: true });
  try {
    assert.equal(database.query<{ integrity_check: string }, []>("PRAGMA integrity_check").get()?.integrity_check, "ok");
    const metadata = Object.fromEntries(database.query<{ key: string; value: string }, []>("SELECT key,value FROM meta ORDER BY key").all()
      .map(({ key, value }) => [key, key.endsWith("_v1") ? jsonRecord(value) : value]));
    const schema = database.query("SELECT type,name,tbl_name,sql FROM sqlite_schema ORDER BY name").all();
    const rows = Object.fromEntries(["nodes", "edges", "evidence", "claims", "task_frames", "context_packs"].map((table) => [
      table, database.query<Record<string, unknown>, []>(`SELECT * FROM ${table} ORDER BY id`).all().map((row) =>
        Object.fromEntries(Object.entries(row).map(([field, value]) => {
          if (typeof value !== "string" || !["tags", "metadata", "evidence"].includes(field)) return [field, value];
          const json: unknown = JSON.parse(value);
          return [field, json];
        }))),
    ]));
    return { metadata, schema, rows };
  } finally { database.close(); }
}
function removeDatabase() {
  for (const name of readdirSync(workspace).filter((entry) => /^semctx\.db(?:-wal|-shm|-journal)?$/u.test(entry))) {
    rmSync(join(workspace, name));
  }
}
function compareIndex(nativeIndex: Record<string, unknown>, referenceIndex: Record<string, unknown>,
  nativeMetadata: Record<string, unknown>, referenceMetadata: Record<string, unknown>) {
  const capturedAt = nativeMetadata["indexed_at"];
  assert(typeof capturedAt === "string" && /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z$/u.test(capturedAt));
  const plane = record(referenceMetadata["plane_a_index_snapshot_v1"]);
  const control = record(referenceMetadata["control_index_snapshot_v1"]);
  plane["capturedAt"] = capturedAt;
  const planeHash = digestCanonical(plane);
  control["capturedAt"] = capturedAt;
  control["planeAIndexSnapshotHash"] = planeHash;
  referenceMetadata["indexed_at"] = capturedAt;
  const seal = record(referenceIndex["freshnessSeal"]);
  seal["indexedAt"] = capturedAt;
  seal["planeAIndexSnapshotHash"] = planeHash;
  seal["indexedPlaneAIndexSnapshotHash"] = planeHash;
  delete seal["sealHash"];
  seal["sealHash"] = "sha256:" + createHash("sha256")
    .update("semctx:control-freshness-seal:v1\0").update(serializeControlReport(seal)).digest("hex");
  assert.equal(Object.keys(nativeMetadata).length, 10);
  compare(nativeMetadata, referenceMetadata, "SQLite metadata");
  compare(nativeIndex, referenceIndex, "index report");
}
function verifyCases() {
  const cases = [
    [["--json"], 0, "PASS"],
    [["--base", "HEAD", "--json"], 0, "PASS"],
    [["--base", "verify-base", "--json"], 0, "WARN"],
    [["--base", "verify-base", "--strict", "--json"], 3, "WARN"],
    [["--base", "verify-base", "--fail-on", "none", "--json"], 0, "WARN"],
    [["--base", "verify-base", "--format", "github"], 0, null],
    [["--base", "verify-base"], 0, null],
    [["--base", "unavailable", "--json"], 1, null],
  ] as const;
  const bytes = readFileSync(databasePath);
  for (const [args, code, verdict] of cases) {
    const command = ["verify", "diff", ...args];
    const expected = Bun.spawnSync([...cli, ...command], { cwd: root, env: gitEnv });
    const observed = runNative(command, code);
    assert.equal(expected.exitCode, code);
    assert.equal(observed.stderr, expected.stderr.toString());
    if (verdict === null) {
      assert.equal(observed.stdout, expected.stdout.toString());
    } else {
      const report = jsonRecord(observed.stdout);
      assert.equal(report["verdict"], verdict);
      compare(report, jsonRecord(expected.stdout.toString()), "read-only Python verify diff");
    }
  }
  if (!firstRecordEnabled) {
    assert.match(runNative(["verify", "diff", "--record", "--json"], 2).stderr, /outside native preview scope/u);
  }
  assert.match(runNative(["verify", "diff", "--staged", "--json"], 2).stderr, /outside native preview scope/u);

  const changedSource = join(root, "consumer.py");
  writeFileSync(changedSource, sources["consumer.py"] + "def changed(): return 9\n");
  try {
    const expected = jsonRecord(reference([...cli, "verify", "diff", "--json"], 3));
    assert.equal(expected["verdict"], "BLOCK");
    assert.match(runNative(["verify", "diff", "--json"], 2).stderr, /outside native preview scope/u);
  } finally {
    writeFileSync(changedSource, sources["consumer.py"]);
  }
  assert.deepEqual(readFileSync(databasePath), bytes);
  assert.equal(existsSync(statePath), false);
}

try {
  mkdirSync(workspace, { recursive: true });
  mkdirSync(join(root, "src"));
  mkdirSync(gitOnlyPath);
  const gitExecutable = Bun.which("git");
  assert(gitExecutable);
  symlinkSync(gitExecutable, join(gitOnlyPath, "git"));
  assert.deepEqual(readdirSync(gitOnlyPath), ["git"]);
  const git = ["git", "-c", `core.hooksPath=${temporary}`];
  reference([...git, "init", "-q", "-b", "main"]);
  writeFileSync(join(root, ".gitignore"), ".semctx/\n");
  writeFileSync(join(workspace, "config.json"), JSON.stringify(config));
  for (const [path, content] of Object.entries(sources)) writeFileSync(join(root, path), content);
  reference([...git, "add", "-f", ".gitignore", ...Object.keys(sources)]);
  reference([...git, "-c", "user.email=fixture@example.test", "-c", "user.name=Fixture", "commit", "-qm", "fixture"]);

  reference([...git, "branch", "verify-base"]);
  writeFileSync(join(root, "src/service.py"), sources["src/service.py"] + "def added(): return service()\n");
  reference([...git, "add", "src/service.py"]);
  reference([...git, "-c", "user.email=fixture@example.test", "-c", "user.name=Fixture", "commit", "-qm", "add service helper"]);

  if (!firstRecordEnabled) {
    assert.match(runNative(["index", "--record", "--json"], 1).stderr, /PYTHON_INDEX_PREVIEW_REFUSED.*verification recording/u);
  }
  assert.match(runNative(["index", "--record=false", "--json"], 1).stderr, /PYTHON_INDEX_PREVIEW_REFUSED.*verification recording/u);
  assert.deepEqual(readdirSync(workspace), ["config.json"]);
  const nativeIndex = jsonRecord(runNative(["index", "--json"]).stdout);
  const initial = stored();
  verifyCases();
  compare(jsonRecord(runNative(["status", "--json"]).stdout), jsonRecord(reference([...cli, "status", "--json"])), "native status");
  compare(jsonRecord(runNative(["index-health", "--json"], 2).stdout),
    jsonRecord(reference([...cli, "index-health", "--json"], 2)), "native index-health");

  const database = new Database(databasePath);
  try {
    database.run("INSERT INTO task_frames VALUES (?1, ?2, ?3, ?4)", ["frame", "prior task", "{}", "2026-01-01T00:00:00.000Z"]);
    database.run("INSERT INTO context_packs VALUES (?1, ?2, ?3, ?4)", ["pack", "frame", "{}", "2026-01-01T00:00:00.000Z"]);
  } finally { database.close(); }
  const taskRows = stored().rows["task_frames"];
  const packRows = stored().rows["context_packs"];
  const sameCommit = runNative(["index", "--json"]);
  const sameCommitStore = stored();
  assert.equal(sameCommit.stderr, "");
  const referenceSameCommit = reference([...cli, "index", "--json"]);
  const referenceSameStore = stored();
  compareIndex(jsonRecord(sameCommit.stdout), jsonRecord(referenceSameCommit),
    sameCommitStore.metadata, referenceSameStore.metadata);
  compare(sameCommitStore.rows, referenceSameStore.rows, "same-HEAD re-index rows");
  assert.deepEqual(referenceSameStore.rows["task_frames"], taskRows);
  assert.deepEqual(referenceSameStore.rows["context_packs"], packRows);
  assert.equal(existsSync(statePath), false);
  const databaseBefore = readFileSync(databasePath);
  writeFileSync(statePath, "{\"version\":3,\"verdict\":\"PASS\"}\n");
  const baselineBefore = readFileSync(statePath);
  const repeatedRecord = runNative(["index", "--record"], 1);
  assert.match(repeatedRecord.stderr, firstRecordEnabled
    ? /PYTHON_INDEX_PREVIEW_REFUSED.*expected a compatible v3 verification baseline/u
    : /PYTHON_INDEX_PREVIEW_REFUSED.*verification recording/u);
  assert.deepEqual(readFileSync(databasePath), databaseBefore);
  assert.deepEqual(readFileSync(statePath), baselineBefore);
  rmSync(statePath);

  removeDatabase();
  const referenceIndex = jsonRecord(reference([...cli, "index", "--json"]));
  const expected = stored();
  verifyCases();
  compareIndex(nativeIndex, referenceIndex, initial.metadata, expected.metadata);
  compare(initial.schema, expected.schema, "SQLite schema");
  compare(initial.rows, expected.rows, "SQLite rows");
  assert.equal(existsSync(statePath), false);
  removeDatabase();
  const human = (output: string) => output.replace(/seal sha256:[0-9a-f]{64}/u, "seal <capture>");
  const nativeHuman = human(runNative(["index"]).stdout);
  removeDatabase();
  assert.equal(nativeHuman, human(reference([...cli, "index"])));
  reference([...cli, "index", "--record", "--json"]);
  const originalBaseline = readFileSync(statePath);
  const baselineStat = lstatSync(statePath);
  const priorDatabase = readFileSync(databasePath);
  const sameBaseline = runNative(["index", "--json"]);
  assert.equal(sameBaseline.stderr, "");
  assert.deepEqual(readFileSync(statePath), originalBaseline);
  writeFileSync(join(root, "src/service.py"), sources["src/service.py"] + "def next_revision(): return 2\n");
  reference([...git, "add", "src/service.py"]);
  reference([...git, "-c", "user.email=fixture@example.test", "-c", "user.name=Fixture", "commit", "-qm", "advance Python head"]);
  writeFileSync(databasePath, priorDatabase);
  const stale = runNative(["index", "--json"]);
  const nativeStale = stored();
  assert.deepEqual(readFileSync(statePath), originalBaseline);
  assert.match(stale.stderr, /stale verification baseline was preserved/u);
  writeFileSync(databasePath, priorDatabase);
  const bunStale = Bun.spawnSync([...cli, "index", "--json"], { cwd: root, env: gitEnv });
  assert.equal(bunStale.exitCode, 0, bunStale.stderr.toString());
  assert.equal(stale.stderr, bunStale.stderr.toString());
  const referenceStale = stored();
  compareIndex(jsonRecord(stale.stdout), jsonRecord(bunStale.stdout.toString()),
    nativeStale.metadata, referenceStale.metadata);
  compare(nativeStale.rows, referenceStale.rows, "new-HEAD re-index rows");
  assert.deepEqual(readFileSync(statePath), originalBaseline);

  assert.equal(lstatSync(statePath).ino, baselineStat.ino);
  assert.equal(lstatSync(statePath).mtimeMs, baselineStat.mtimeMs);

  const upToDate = readFileSync(databasePath);
  const committedSource = readFileSync(join(root, "src/service.py"), "utf8");
  writeFileSync(join(root, "src/service.py"), committedSource + "def uncommitted(): return 3\n");
  assert.match(runNative(["index", "--json"], 1).stderr, /Python re-index requires a clean working tree/u);
  assert.deepEqual(readFileSync(databasePath), upToDate);
  assert.deepEqual(readFileSync(statePath), originalBaseline);

} finally {
  rmSync(temporary, { recursive: true, force: true });
}
