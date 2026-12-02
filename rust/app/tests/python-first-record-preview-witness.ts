import { Database } from "bun:sqlite";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { isAbsolute, join } from "node:path";
import { serializeControlReport } from "../../../packages/control-model/src/canonical";
import { canonicalJson, digestCanonical } from "../../../packages/plane-a-internal/src/index";
import { compareRepeatedPythonRecord } from "./python-repeat-record-witness";

const native = process.argv[2];
assert(native !== undefined && isAbsolute(native), "expected the absolute path to the installed native CLI");
assert(process.platform !== "win32");
const temporary = mkdtempSync(join(tmpdir(), "semctx-first-python-record-"));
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

function readImpact() {
  const database = readFileSync(databasePath);
  const baseline = readFileSync(statePath);
  const files = readdirSync(workspace).sort();
  const json = ["impact", "diff", "--json"];
  const actual = runNative(json);
  assert.deepEqual(actual, reference(json));
  for (const flags of [[], ["--staged", "--json"], ["--base", "HEAD"]]) {
    const args = ["impact", "diff", ...flags];
    assert.deepEqual(runNative(args), reference(args));
  }
  const impactJson = jsonObject(actual.stdout);
  const binding = object(object(impactJson["analysis"])["binding"]);
  assert.deepEqual(binding, {
    status: "bound", rangeSide: "old", breaks: [], freshness: { verdict: "FRESH", reasons: [] },
  });
  const destination = join(temporary, "python impact.json");
  assert.match(runNative(["impact", "diff", "--output", destination], 2).stderr, /outside native preview scope/u);
  assert(!readdirSync(temporary).includes("python impact.json"));
  assert.deepEqual(readdirSync(workspace).sort(), files);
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
  call([...git, "init", "-q", "-b", "main"], gitEnv, 0);
  writeFileSync(join(workspace, "config.json"), JSON.stringify({
    version: 2, selectionMode: "globs-v1", languages: { python: "on" },
    include: ["**/*.py"], exclude: [], docsDirs: [], migrationsDirs: [], testGlobs: [],
    semanticProvider: "none", blockingRules: [],
  }));
  writeFileSync(join(root, ".gitignore"), ".semctx/\n");
  writeFileSync(join(root, "fixture.py"), "from external import *\ndef selected(): return 1\n");
  call([...git, "add", "-f", ".gitignore", "fixture.py"], gitEnv, 0);
  call([...git, "-c", "user.email=fixture@example.test", "-c", "user.name=Fixture", "commit", "-qm", "fixture"], gitEnv, 0);

  const direct = ["verify", "diff", "--record", "--json"];
  const rebuild = ["index", "--record", "--json"];
  assert.deepEqual(runNative(direct, 1), reference(direct, 1));
  assert.deepEqual(readdirSync(workspace), ["config.json"]);
  const nativeIndex = jsonObject(runNative(rebuild).stdout);
  const nativeEvidence = evidence();
  const nativeDatabase = readDatabase();
  assert.equal(object(nativeIndex["freshnessSeal"])["indexedAt"], nativeEvidence.clock);
  assert.equal(object(object(nativeIndex["verification"])["report"])["verdict"], "PASS");
  const existingDatabase = readFileSync(databasePath);
  assert.match(runNative(rebuild, 1).stderr, /first Python index requires workspace containing only config/u);
  assert.deepEqual(readFileSync(databasePath), existingDatabase);
  assert.equal(readFileSync(statePath, "utf8"), nativeEvidence.bytes);
  readback();
  readImpact();

  rmSync(databasePath);
  rmSync(statePath);
  const bunIndex = jsonObject(reference(rebuild).stdout);
  const bunEvidence = evidence();
  const bunDatabase = readDatabase();
  assert.equal(object(bunIndex["freshnessSeal"])["indexedAt"], bunEvidence.clock);
  sameEvidence(nativeEvidence, bunEvidence);
  sameRecoveryAtClock(bunIndex, bunDatabase, nativeEvidence.clock);
  compare(nativeIndex, bunIndex);
  compare(nativeDatabase, bunDatabase);
  compareRepeatedPythonRecord(workspace, runNative, reference);
  readback();
  readImpact();

  rmSync(statePath);
  const directDatabase = readFileSync(databasePath);
  const nativeDirect = jsonObject(runNative(direct).stdout);
  const firstDirect = evidence();
  readback();
  rmSync(statePath);
  compare(nativeDirect, jsonObject(reference(direct).stdout));
  sameEvidence(firstDirect, evidence());
  assert.deepEqual(readFileSync(databasePath), directDatabase);
  readback();
  for (const format of ["text", "github"]) {
    const command = ["verify", "diff", "--record", "--format", format];
    rmSync(statePath);
    const actual = runNative(command);
    const actualEvidence = evidence();
    rmSync(statePath);
    assert.deepEqual(actual, reference(command));
    sameEvidence(actualEvidence, evidence());
    assert.deepEqual(readFileSync(databasePath), directDatabase);
  }
  const lastBaseline = readFileSync(statePath);
  const unsupported = ["verify", "diff", "--base", "HEAD", "--record", "--json"];
  assert.deepEqual(runNative(unsupported, 1), reference(unsupported, 1));
  assert.deepEqual(readFileSync(statePath), lastBaseline);
  assert.deepEqual(readFileSync(databasePath), directDatabase);

} finally {
  rmSync(temporary, { recursive: true, force: true });
}
