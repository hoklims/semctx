import { Database } from "bun:sqlite";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { serializeControlReport } from "../../../packages/control-model/src/canonical";
import { canonicalJson, digestCanonical } from "../../../packages/plane-a-internal/src/index";

const launcher = process.argv[2];
const modes = process.argv.slice(3);
assert(modes.every(mode => mode === "--staged" || mode === "--two-files"));
assert.equal(modes.length, new Set(modes).size);
const staged = modes.includes("--staged");
const twoFiles = modes.includes("--two-files");
assert.ok(launcher);
const native = resolve(launcher);
const gitBinary = Bun.which("git");
assert.ok(gitBinary);
const cli = resolve("apps/cli/src/index.ts");
const temporary = realpathSync(mkdtempSync(join(tmpdir(), "semctx-dirty-python-recovery-")));
const gitPath = join(temporary, "git-bin");
const root = join(temporary, "fixture");
const workspace = join(root, ".semctx");
const source = join(root, "service.py");
const helperPath = join(root, "helpers.py");
const trackedPython = twoFiles ? ["helpers.py", "service.py"] : ["service.py"];
const database = join(workspace, "semctx.db");
const state = join(workspace, "verification-state.json");
const env = {
  ...Object.fromEntries(Object.entries(process.env)
    .filter(([name]) => !/^(?:GIT$|GIT_|GCM_)/iu.test(name))),
  GIT_CONFIG_GLOBAL: join(temporary, "gitconfig"), GIT_CONFIG_NOSYSTEM: "1", NO_COLOR: "1",
};
const config = {
  version: 2, selectionMode: "globs-v1", languages: { python: "on" },
  include: ["**/*.py"], exclude: [], docsDirs: [], migrationsDirs: [], testGlobs: [],
  semanticProvider: "none", blockingRules: [],
};
const original = "def service(value):\n    return value\n";
const replacement = original.replace("return value", "return value + 1");

function run(args: string[], path?: string) {
  const result = Bun.spawnSync(args, {
    cwd: root, env: path === undefined ? env : { ...env, PATH: path }, timeout: 30_000,
  });
  return { exit: result.exitCode, stdout: result.stdout.toString(), stderr: result.stderr.toString() };
}
function succeeds(result: ReturnType<typeof run>) {
  assert.equal(result.exit, 0, result.stderr + result.stdout);
  return result;
}
function git(...args: string[]) {
  return succeeds(run(["git", "-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", ...args])).stdout;
}
function runNative(...args: string[]) {
  return run([native, ...args], gitPath);
}
function reference(...args: string[]) {
  return run([process.execPath, cli, ...args]);
}
function bytes() {
  return [readFileSync(database), readFileSync(state)] as const;
}
function restore([db, evidence]: ReturnType<typeof bytes>) {
  writeFileSync(database, db);
  writeFileSync(state, evidence);
}
function object(value: unknown): Record<string, unknown> {
  assert(value !== null && typeof value === "object" && !Array.isArray(value));
  return value as Record<string, unknown>;
}
function inspect() {
  const sql = new Database(database, { readonly: true });
  try {
    assert.equal(sql.query<{ integrity_check: string }, []>("PRAGMA integrity_check").get()?.integrity_check, "ok");
    const rows = Object.fromEntries(["nodes", "edges", "evidence", "claims", "task_frames", "context_packs"].map((table) => [
      table, sql.query<Record<string, unknown>, []>(`SELECT * FROM ${table} ORDER BY id`).all()
        .map(row => Object.fromEntries(Object.entries(row).map(([field, value]) => {
          if (typeof value !== "string" || !["evidence", "metadata", "tags"].includes(field)) return [field, value];
          const parsed: unknown = JSON.parse(value);
          return [field, parsed];
        }))),
    ]));
    const metadata = Object.fromEntries(sql.query<{ key: string; value: string }, []>("SELECT key,value FROM meta ORDER BY key").all()
      .map(({ key, value }) => [key, key.endsWith("_v1") ? object(JSON.parse(value)) : value]));
    return { rows, metadata };
  } finally {
    sql.close();
  }
}
function normalize(result: ReturnType<typeof run>) {
  const output = object(JSON.parse(succeeds(result).stdout));
  const evidence = readFileSync(state, "utf8");
  const baseline = object(JSON.parse(evidence));
  const stamp = baseline["recordedAt"];
  assert(typeof stamp === "string" && /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z$/u.test(stamp));
  const sql = inspect();
  const control = object(sql.metadata["control_index_snapshot_v1"]);
  const plane = object(sql.metadata["plane_a_index_snapshot_v1"]);
  const seal = object(output["freshnessSeal"]);
  assert.equal(control["capturedAt"], stamp);
  assert.equal(plane["capturedAt"], stamp);
  assert.equal(seal["indexedAt"], stamp);
  assert.equal(seal["headAtCapture"], baseline["headCommit"]);
  assert.equal(baseline["verdict"], "WARN");
  assert.equal(object(object(output["verification"])["report"])["verdict"], "WARN");

  control["capturedAt"] = "<clock>";
  plane["capturedAt"] = "<clock>";
  const planeHash = digestCanonical(plane);
  control["planeAIndexSnapshotHash"] = planeHash;
  sql.metadata["indexed_at"] = "<clock>";
  seal["indexedAt"] = "<clock>";
  seal["planeAIndexSnapshotHash"] = planeHash;
  seal["indexedPlaneAIndexSnapshotHash"] = planeHash;
  delete seal["sealHash"];
  seal["sealHash"] = "sha256:" + createHash("sha256")
    .update("semctx:control-freshness-seal:v1\0").update(serializeControlReport(seal)).digest("hex");
  return { output, sql, evidence: evidence.replace(stamp, "<clock>"), stderr: result.stderr };
}

function indexText(result: ReturnType<typeof run>) {
  const view = object(JSON.parse(succeeds(reference("status", "--json")).stdout));
  assert.equal(view["verdict"], "DIRTY_KNOWN");
  const seal = object(view["freshnessSeal"])["sealHash"];
  if (typeof seal !== "string") throw new Error("expected a sealed dirty index");
  const line = `\nseal ${seal}\n`;
  assert(succeeds(result).stdout.includes(line));
  return { ...result, stdout: result.stdout.replace(line, "\nseal <clock-derived hash>\n") };
}

try {
  mkdirSync(workspace, { recursive: true });
  mkdirSync(gitPath);
  symlinkSync(gitBinary, join(gitPath, "git"));
  assert.equal(Bun.which("bun", { PATH: gitPath }), null);
  writeFileSync(env.GIT_CONFIG_GLOBAL, "");
  writeFileSync(join(workspace, "config.json"), JSON.stringify(config));
  writeFileSync(join(root, ".gitignore"), ".semctx/\n");
  writeFileSync(source, original);
  if (twoFiles) writeFileSync(helperPath, "def helper(value):\n    return value * 7\n");
  git("init", "-q");
  git("config", "core.autocrlf", "false");
  git("add", "-f", ".gitignore", ...trackedPython);
  git("commit", "-qm", "fixture");
  succeeds(reference("index", "--record", "--json"));
  const task = object(JSON.parse(succeeds(reference("task", "create", "--text", "Inspect service", "--json")).stdout));
  const taskId = task["id"];
  assert(typeof taskId === "string");
  succeeds(reference("context", "prepare", taskId, "--json"));
  const incumbent = bytes();
  const saved = inspect();
  const priorEvidence = object(JSON.parse(incumbent[1].toString()));
  assert.equal(priorEvidence["verdict"], "PASS");

  writeFileSync(source, replacement);
  git("add", "service.py");
  writeFileSync(source, replacement.replace("+ 1", "+ 2"));
  assert.equal(git("diff", "--name-only"), "service.py\n");
  assert.equal(runNative("index", "--record", "--json").exit, 1);
  assert.deepEqual(bytes(), incumbent);
  git("restore", "--staged", "service.py");

  writeFileSync(source, original + "\ndef helper():\n    return 32\n");
  assert.equal(runNative("index", "--record", "--json").exit, 1);
  assert.deepEqual(bytes(), incumbent);
  assert.equal(normalize(reference("index", "--record", "--json")).output["indexed"], true);
  restore(incumbent);

  writeFileSync(source, replacement);
  if (twoFiles) {
    writeFileSync(helperPath, "def helper(value):\n    return value * 8\n");
    git("add", "service.py");
    const gitIndex = readFileSync(join(root, ".git", "index"));
    assert.equal(runNative("index", "--record", "--json").exit, 1);
    assert.deepEqual(bytes(), incumbent);
    assert.deepEqual(readFileSync(join(root, ".git", "index")), gitIndex);
    git("restore", "--staged", "service.py");

    const incompatible = new Database(database);
    try {
      incompatible.run("UPDATE meta SET value = '0' WHERE key = 'schema_version'");
    } finally {
      incompatible.close();
    }
    const unsupportedSchema = bytes();
    assert.equal(runNative("index", "--record", "--json").exit, 1);
    assert.deepEqual(bytes(), unsupportedSchema);
    restore(incumbent);
    assert.notEqual(runNative("index", "--json").exit, 0);
    assert.deepEqual(bytes(), incumbent);
  }
  rmSync(state);
  assert.equal(runNative("index", "--record", "--json").exit, 1);
  assert.deepEqual(readFileSync(database), incumbent[0]);
  assert.equal(existsSync(state), false);
  restore(incumbent);
  succeeds(reference("index", "--json"));
  const dirtyIndexWithPriorState = bytes();
  assert.equal(runNative("index", "--record", "--json").exit, 1);
  assert.deepEqual(bytes(), dirtyIndexWithPriorState);
  restore(incumbent);
  if (staged) {
    git("add", ...trackedPython);
    assert.equal(git("diff", "--name-only"), "");
    assert.equal(git("show", ":service.py"), readFileSync(source, "utf8"));
    assert.deepEqual(
      git("diff", "HEAD", "--full-index", "--binary"),
      git("diff", "--cached", "HEAD", "--full-index", "--binary"),
    );
    const rejected = runNative("verify", "diff", "--staged", "--record", "--json");
    assert.equal(rejected.exit, 1);
    assert.deepEqual(rejected, reference("verify", "diff", "--staged", "--record", "--json"));
    assert.deepEqual(bytes(), incumbent);
  }

  const gitIndexBeforeRecovery = readFileSync(join(root, ".git", "index"));
  const actual = normalize(runNative("index", "--record", "--json"));
  assert.deepEqual(readFileSync(join(root, ".git", "index")), gitIndexBeforeRecovery);
  if (twoFiles) {
    const currentEvidence = object(JSON.parse(readFileSync(state, "utf8")));
    assert.equal(currentEvidence["headCommit"], priorEvidence["headCommit"]);
    assert.equal(currentEvidence["headTreeHash"], priorEvidence["headTreeHash"]);
    for (const key of ["workingStateHash", "analyzedSourceHash", "contentStateHash", "repositoryStateHash"]) {
      assert.notEqual(currentEvidence[key], priorEvidence[key]);
    }
    assert.equal(currentEvidence["indexStateHash"], staged ? currentEvidence["repositoryStateHash"] : priorEvidence["indexStateHash"]);
    const verification = object(object(actual.output["verification"])["report"]);
    assert.deepEqual(verification["changedFiles"], trackedPython);
  }
  assert.deepEqual(actual.sql.rows["task_frames"], saved.rows["task_frames"]);
  assert.deepEqual(actual.sql.rows["context_packs"], saved.rows["context_packs"]);
  if (staged) {
    assert.equal(git("diff", "--name-only"), "");
    assert.equal(git("diff", "--cached", "--name-only"), trackedPython.join("\n") + "\n");
    const stateAfterRecovery = bytes();
    for (const flags of [[], ["--json"], ["--strict", "--json"], ["--format", "github"]]) {
      assert.deepEqual(runNative("verify", "diff", "--staged", ...flags), reference("verify", "diff", "--staged", ...flags));
    }
    const rejected = runNative("verify", "diff", "--staged", "--record", "--json");
    assert.equal(rejected.exit, 1);
    assert.deepEqual(rejected, reference("verify", "diff", "--staged", "--record", "--json"));
    assert.deepEqual(bytes(), stateAfterRecovery);
  }
  const read = runNative("verify", "diff", "--json");
  assert.deepEqual(read, reference("verify", "diff", "--json"));
  const recorded = bytes();
  const verificationIndex = readFileSync(join(root, ".git", "index"));
  const verificationSources = trackedPython.map(path => readFileSync(join(root, path)));
  const verificationFiles = readdirSync(workspace).sort();
  function recordedDiff(result: ReturnType<typeof run>) {
    const [currentDatabase, currentState] = bytes();
    assert.deepEqual(currentDatabase, recorded[0]);
    assert.deepEqual(readFileSync(join(root, ".git", "index")), verificationIndex);
    assert.deepEqual(trackedPython.map(path => readFileSync(join(root, path))), verificationSources);
    assert.deepEqual(readdirSync(workspace).sort(), verificationFiles);
    const old = object(JSON.parse(recorded[1].toString()));
    const next = object(JSON.parse(currentState.toString()));
    const timestamp = next["recordedAt"];
    assert(typeof timestamp === "string" && /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z$/u.test(timestamp));
    assert.notEqual(timestamp, old["recordedAt"]);
    assert.equal(next["verdict"], "WARN");
    const state = currentState.toString().replace(timestamp, "<clock>");
    const oldTimestamp = old["recordedAt"];
    assert(typeof oldTimestamp === "string");
    assert.equal(state, recorded[1].toString().replace(oldTimestamp, "<clock>"));
    return { result, state };
  }
  for (const [flags, exit] of [
    [[], 0], [["--strict", "--json"], 3], [["--format", "github"], 0],
  ] as const) {
    const referenceResult = recordedDiff(reference("verify", "diff", "--record", ...flags));
    assert.equal(referenceResult.result.exit, exit);
    restore(recorded);
    const nativeResult = recordedDiff(runNative("verify", "diff", "--record", ...flags));
    assert.deepEqual(nativeResult, referenceResult);
    restore(recorded);
  }
  if (twoFiles) {
    const original = recorded[1].toString();
    const wrongVerdict = original.replace('"verdict": "WARN"', '"verdict": "PASS"');
    assert.notEqual(wrongVerdict, original);
    for (const unsupported of [wrongVerdict, original.trim()]) {
      assert.notEqual(unsupported, original);
      writeFileSync(state, unsupported);
      assert.notEqual(runNative("verify", "diff", "--record", "--json").exit, 0);
      assert.deepEqual(readFileSync(database), recorded[0]);
      assert.equal(readFileSync(state, "utf8"), unsupported);
      assert.deepEqual(readFileSync(join(root, ".git", "index")), verificationIndex);
      restore(recorded);
    }
  }
  const status = reference("status", "--json");
  assert.match(status.stdout, /"verdict":\s*"DIRTY_KNOWN"/u);
  const health = reference("index-health", "--json");
  assert.equal(health.exit, 2, health.stderr + health.stdout);
  assert.match(health.stdout, /"status":\s*"partial"/u);
  for (const command of [
    ["status"], ["status", "--json"], ["index-health"], ["index-health", "--json"],
    ["index-health", "--json", "--summary"],
  ]) {
    assert.deepEqual(runNative(...command), reference(...command), command.join(" "));
    assert.deepEqual(bytes(), recorded);
  }
  writeFileSync(source, replacement + "\n# Further ordinary source change\n");
  for (const command of ["status", "index-health"]) {
    const refused = runNative(command, "--json");
    assert.equal(refused.exit, 2, refused.stderr + refused.stdout);
    assert.equal(refused.stdout, "");
    assert.match(refused.stderr, /outside native preview scope/u);
    assert.deepEqual(bytes(), recorded);
  }
  assert.notEqual(runNative("verify", "diff", "--record", "--json").exit, 0);
  assert.deepEqual(bytes(), recorded);
  writeFileSync(source, replacement);
  rmSync(state);
  assert.notEqual(runNative("verify", "diff", "--record", "--json").exit, 0);
  assert.deepEqual(readFileSync(database), recorded[0]);
  assert.equal(existsSync(state), false);
  restore(incumbent);
  const expected = normalize(reference("index", "--record", "--json"));
  assert.equal(canonicalJson(actual), canonicalJson(expected));

  restore(incumbent);
  const text = indexText(runNative("index", "--record"));
  restore(incumbent);
  assert.deepEqual(text, indexText(reference("index", "--record")));
} finally {
  rmSync(temporary, { recursive: true, force: true });
}
