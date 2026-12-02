import { Database } from "bun:sqlite";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { serializeControlReport } from "../packages/control-model/src/canonical";
import { digestCanonical } from "../packages/plane-a-internal/src/index";
import { cargoExecutable, preparePinnedPythonAssets, runPinnedPythonBuild } from "./native-python-assets";

assert.equal(process.platform, "win32", "expected a native Windows host");
assert.equal(process.argv.length, 2, "usage: bun scripts/prove-windows-python-first-record.ts");
const source = resolve(import.meta.dir, "..");
const host = "x86_64-pc-windows-msvc";
assert.match(runPinnedPythonBuild(["rustc", "-vV"], source), /^host: x86_64-pc-windows-msvc$/mu);
const scratch = realpathSync(mkdtempSync(join(tmpdir(), "semctx-win-python-record-")));
const root = join(scratch, "repository");
const workspace = join(root, ".semctx");
const database = join(workspace, "semctx.db");
const statePath = join(workspace, "verification-state.json");
const manifest = "rust/app/Cargo.toml";
const features = "native-only,python-index-windows-first-record-proof";
const expectedFiles = ["config.json", "semctx.db", "verification-state.json"];

function record(value: unknown): Record<string, unknown> {
  assert(value !== null && typeof value === "object" && !Array.isArray(value));
  return value as Record<string, unknown>;
}

function stored() {
  const index = new Database(database, { readonly: true });
  try {
    assert.equal(index.query<{ integrity_check: string }, []>("PRAGMA integrity_check").get()?.integrity_check, "ok");
    const metadata = Object.fromEntries(index.query<{ key: string; value: string }, []>("SELECT key,value FROM meta ORDER BY key").all()
      .map(({ key, value }) => [key, key.endsWith("_v1") ? record(JSON.parse(value)) : value]));
    const rows = ["nodes", "edges", "claims", "evidence", "task_frames", "context_packs"].map((table) =>
      index.query("SELECT * FROM " + table + " ORDER BY id").all());
    return { metadata, rows };
  } finally { index.close(); }
}

try {
  const producer = preparePinnedPythonAssets(source, scratch, manifest, features, host);
  const buildJson = runPinnedPythonBuild([
    "cargo", "build", "--locked", "--release", "--manifest-path", manifest,
    "--features", features, "--target", host, "--target-dir", join(scratch, "target"),
    "--bin", "semctx", "--message-format=json-render-diagnostics",
  ], source, { ...process.env, SEMCTX_PINNED_LEZER_BUILD_INPUT: producer.input });
  const native = cargoExecutable(buildJson, producer.packageId, "semctx", "bin");
  const git = Bun.which("git");
  assert(git !== null);
  const gitPath = dirname(git);
  assert(Bun.which("git", { PATH: gitPath }));
  assert.equal(Bun.which("bun", { PATH: gitPath }), null);
  const env = Object.fromEntries(Object.entries(process.env)
    .filter(([key]) => !/^(?:GIT$|GIT_|GCM_|PATH$|SEMCTX_)/iu.test(key)));
  env["GIT_CONFIG_GLOBAL"] = join(scratch, "gitconfig");
  env["GIT_CONFIG_NOSYSTEM"] = "1";
  env["NO_COLOR"] = "1";
  env["PATH"] = gitPath;

  function run(argv: string[], code: number) {
    const result = Bun.spawnSync(argv, { cwd: root, env, timeout: 30_000 });
    const output = { stdout: result.stdout.toString(), stderr: result.stderr.toString() };
    assert.equal(result.exitCode, code, output.stderr + output.stdout);
    return output;
  }
  function runGit(args: string[]) {
    run([git!, "-c", `core.hooksPath=${scratch}`, ...args], 0);
  }
  function reference(args: string[], code = 0) {
    return run([process.execPath, join(source, "apps/cli/src/index.ts"), ...args], code);
  }

  mkdirSync(workspace, { recursive: true });
  runGit(["init", "-q", "-b", "main"]);
  runGit(["config", "core.autocrlf", "false"]);
  writeFileSync(join(root, ".gitignore"), ".semctx/\n");
  writeFileSync(join(root, "fixture.py"), "from external import *\ndef selected(): return 1\n");
  writeFileSync(join(workspace, "config.json"), JSON.stringify({
    version: 2, selectionMode: "globs-v1", languages: { python: "on" },
    include: ["**/*.py"], exclude: [], docsDirs: [], migrationsDirs: [], testGlobs: [],
    semanticProvider: "none", blockingRules: [],
  }));
  runGit(["add", "-f", ".gitignore", "fixture.py"]);
  runGit(["-c", "user.email=fixture@example.test", "-c", "user.name=Fixture", "commit", "-qm", "fixture"]);

  const direct = ["verify", "diff", "--record", "--json"];
  const rebuild = ["index", "--record", "--json"];
  assert.match(run([native, ...direct], 2).stderr, /outside native preview scope/u);
  assert.deepEqual(readdirSync(workspace), ["config.json"]);
  const python = join(root, "fixture.py");
  const originalPython = readFileSync(python);
  const config = readFileSync(join(workspace, "config.json"));
  const editedPython = "from external import *\ndef selected(): return 2\n";
  writeFileSync(python, editedPython);
  assert.match(run([native, ...rebuild], 1).stderr, /first Python evidence requires a clean working tree/u);
  assert.equal(readFileSync(python, "utf8"), editedPython);
  assert.deepEqual(readFileSync(join(workspace, "config.json")), config);
  assert.deepEqual(readdirSync(workspace), ["config.json"]);
  writeFileSync(python, originalPython);
  const nativeIndex = record(JSON.parse(run([native, ...rebuild], 0).stdout));
  const baseline = readFileSync(statePath, "utf8");
  const state = record(JSON.parse(baseline));
  const clock = state["recordedAt"];
  assert(typeof clock === "string" && /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z$/u.test(clock));
  assert.equal(state["version"], 3);
  assert.equal(state["verdict"], "PASS");
  assert.equal(state["verdict"], record(record(nativeIndex["verification"])["report"])["verdict"]);
  assert.equal(record(nativeIndex["freshnessSeal"])["indexedAt"], clock);
  const nativeStore = stored();
  assert.deepEqual(readdirSync(workspace).sort(), expectedFiles);
  const bytes = readFileSync(database);
  for (const [command, code] of [["status", 0], ["index-health", 2]] as const) {
    const args = [command, "--json"];
    assert.deepEqual(JSON.parse(run([native, ...args], code).stdout), JSON.parse(reference(args, code).stdout));
  }
  assert.match(run([native, ...rebuild], 1).stderr, /first Python index requires workspace containing only config/u);
  assert.match(run([native, ...direct], 2).stderr, /outside native preview scope/u);
  assert.deepEqual(readFileSync(database), bytes);
  assert.equal(readFileSync(statePath, "utf8"), baseline);
  assert.deepEqual(readdirSync(workspace).sort(), expectedFiles);

  rmSync(database);
  assert.match(run([native, ...rebuild], 1).stderr, /first Python index requires workspace containing only config/u);
  assert.equal(readFileSync(statePath, "utf8"), baseline);
  assert.deepEqual(readdirSync(workspace).sort(), ["config.json", "verification-state.json"]);
  rmSync(statePath);
  const referenceIndex = record(JSON.parse(reference(rebuild).stdout));
  const referenceState = record(JSON.parse(readFileSync(statePath, "utf8")));
  const referenceStore = stored();
  assert.equal(record(referenceIndex["freshnessSeal"])["indexedAt"], referenceState["recordedAt"]);
  referenceState["recordedAt"] = clock;
  assert.equal(JSON.stringify(referenceState, null, 2) + "\n", baseline);
  const plane = record(referenceStore.metadata["plane_a_index_snapshot_v1"]);
  const control = record(referenceStore.metadata["control_index_snapshot_v1"]);
  plane["capturedAt"] = clock;
  const planeHash = digestCanonical(plane);
  control["capturedAt"] = clock;
  control["planeAIndexSnapshotHash"] = planeHash;
  referenceStore.metadata["indexed_at"] = clock;
  const seal = record(referenceIndex["freshnessSeal"]);
  seal["indexedAt"] = clock;
  seal["planeAIndexSnapshotHash"] = planeHash;
  seal["indexedPlaneAIndexSnapshotHash"] = planeHash;
  delete seal["sealHash"];
  seal["sealHash"] = "sha256:" + createHash("sha256")
    .update("semctx:control-freshness-seal:v1\0").update(serializeControlReport(seal)).digest("hex");
  assert.deepEqual(nativeIndex, referenceIndex);
  assert.deepEqual(nativeStore, referenceStore);
  console.log("Windows Python first-record parity passed: report, verification state, SQLite rows and metadata");

  writeFileSync(database, bytes);
  writeFileSync(statePath, baseline);
  const verify = ["verify", "diff", "--json"];
  const verified = record(JSON.parse(run([native, ...verify], 0).stdout));
  assert.equal(verified["verdict"], "PASS");
  assert.deepEqual(verified, JSON.parse(reference(verify).stdout));
  rmSync(statePath);
  assert.match(run([native, ...verify], 2).stderr, /outside native preview scope/u);
  assert.deepEqual(readFileSync(database), bytes);
  assert.deepEqual(readdirSync(workspace).sort(), ["config.json", "semctx.db"]);
  writeFileSync(statePath, baseline);
  for (const flags of [["--staged"], ["--base", "HEAD"]]) {
    assert.match(run([native, ...verify, ...flags], 2).stderr, /outside native preview scope/u);
  }
  writeFileSync(python, editedPython);
  assert.match(run([native, ...verify], 2).stderr, /outside native preview scope/u);
  assert.equal(readFileSync(python, "utf8"), editedPython);
  runGit(["add", "--", "fixture.py"]);
  runGit(["-c", "user.email=fixture@example.test", "-c", "user.name=Fixture", "commit", "-qm", "stale"]);
  assert.match(run([native, ...verify], 2).stderr, /outside native preview scope/u);
  assert.deepEqual(readFileSync(database), bytes);
  assert.equal(readFileSync(statePath, "utf8"), baseline);
  assert.deepEqual(readdirSync(workspace).sort(), expectedFiles);
  console.log("Windows Python verified-read parity and immutable refusals passed");
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
