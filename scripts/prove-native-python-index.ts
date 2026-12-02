import { Database } from "bun:sqlite";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, isAbsolute, join, resolve } from "node:path";
import { cargoExecutable, preparePinnedPythonAssets, runPinnedPythonBuild } from "./native-python-assets";

const [installedCli, ...extra] = process.argv.slice(2);
assert(extra.length === 0 && (installedCli === undefined || isAbsolute(installedCli)),
  "usage: bun scripts/prove-native-python-index.ts [absolute-installed-cli]");
const source = resolve(import.meta.dir, "..");
const scratch = realpathSync(mkdtempSync(join(tmpdir(), "semctx-native-python-proof-")));
const root = join(scratch, "repository");
const workspace = join(root, ".semctx");
const database = join(workspace, "semctx.db");
const cargoTarget = join(scratch, "target");
const manifest = "rust/app/Cargo.toml";
const features = "native-only,python-index-preview";

function buildNativeCli(): string {
  const host = /^host: ([\w-]+)$/mu.exec(runPinnedPythonBuild(["rustc", "-vV"], source))?.[1];
  assert(host !== undefined, "expected Rust host target");
  const producer = preparePinnedPythonAssets(source, scratch, manifest, features, host);
  const buildJson = runPinnedPythonBuild([
    "cargo", "build", "--locked", "--release", "--manifest-path", manifest,
    "--features", features, "--target", host, "--target-dir", cargoTarget,
    "--bin", "semctx", "--message-format=json-render-diagnostics",
  ], source, { ...process.env, SEMCTX_PINNED_LEZER_BUILD_INPUT: producer.input });
  return cargoExecutable(buildJson, producer.packageId, "semctx", "bin");
}

try {
  const native = installedCli === undefined ? buildNativeCli() : realpathSync(installedCli);
  const git = Bun.which("git");
  assert(git !== null);
  const gitPath = process.platform === "win32" ? dirname(git) : join(scratch, "git-bin");
  if (process.platform !== "win32") {
    mkdirSync(gitPath);
    symlinkSync(git, join(gitPath, "git"));
  }
  assert(Bun.which("git", { PATH: gitPath }));
  assert.equal(Bun.which("bun", { PATH: gitPath }), null);
  const fixtureEnv = Object.fromEntries(Object.entries(process.env)
    .filter(([key]) => !/^(?:GIT$|GIT_|GCM_|PATH$|SEMCTX_)/iu.test(key)));
  fixtureEnv["GIT_CONFIG_GLOBAL"] = join(scratch, "gitconfig");
  fixtureEnv["GIT_CONFIG_NOSYSTEM"] = "1";
  fixtureEnv["NO_COLOR"] = "1";
  function observe(argv: string[], code: number, env = fixtureEnv) {
    const result = Bun.spawnSync(argv, { cwd: root, env, timeout: 30_000 });
    const output = { stdout: result.stdout.toString(), stderr: result.stderr.toString() };
    assert.equal(result.exitCode, code, output.stderr + output.stdout);
    return output;
  }
  function runGit(args: string[]) {
    observe([git!, "-c", `core.hooksPath=${scratch}`, ...args], 0);
  }
  function runNative(command: string, code: number, ...flags: string[]) {
    return observe([native, command, "--json", ...flags], code, { ...fixtureEnv, PATH: gitPath });
  }
  function assertIndexed() {
    const indexed: unknown = JSON.parse(runNative("index", 0).stdout);
    assert(indexed !== null && typeof indexed === "object" && "indexed" in indexed && indexed.indexed === true);
    assert.deepEqual(readdirSync(workspace).sort(), ["config.json", "semctx.db"]);
    const bytes = readFileSync(database);
    assert.equal(bytes.subarray(0, 16).toString(), "SQLite format 3\0");
    assert.deepEqual([...bytes.subarray(18, 20)], [1, 1]);
  }
  function storedRows() {
    const index = new Database(database, { readonly: true });
    try {
      return ["nodes", "edges", "claims", "evidence", "task_frames", "context_packs"].map((table) =>
        index.query("SELECT * FROM " + table + " ORDER BY id").all());
    } finally { index.close(); }
  }
  function assertRecordRefusal() {
    const refusal = runNative("index", 1, "--record");
    assert.equal(refusal.stdout, "");
    assert.match(refusal.stderr, /PYTHON_INDEX_PREVIEW_REFUSED.*verification recording/u);
  }
  function referenceRead(command: string, code: number) {
    return observe([process.execPath, join(source, "apps/cli/src/index.ts"), command, "--json"], code,
      { ...fixtureEnv, PATH: gitPath });
  }

  mkdirSync(workspace, { recursive: true });
  runGit(["init", "-q", "-b", "main"]);
  runGit(["config", "core.autocrlf", "false"]);
  writeFileSync(join(root, ".gitignore"), ".semctx/\n");
  writeFileSync(join(root, "service.py"), "def service(): return 1\n");
  writeFileSync(join(workspace, "config.json"), JSON.stringify({
    version: 2, selectionMode: "globs-v1", languages: { python: "on" },
    include: ["**/*.py"], exclude: [], docsDirs: [], migrationsDirs: [], testGlobs: [],
    semanticProvider: "none", blockingRules: [],
  }));
  runGit(["add", "-f", ".gitignore", "service.py"]);
  runGit(["-c", "user.email=fixture@example.test", "-c", "user.name=Fixture", "commit", "-qm", "fixture"]);
  assertRecordRefusal();
  assert.deepEqual(readdirSync(workspace), ["config.json"]);
  assertIndexed();
  const store = new Database(database);
  try {
    store.run("INSERT INTO task_frames VALUES (?1, ?2, ?3, ?4)", ["frame", "prior task", "{}", "2026-01-01T00:00:00.000Z"]);
    store.run("INSERT INTO context_packs VALUES (?1, ?2, ?3, ?4)", ["pack", "frame", "{}", "2026-01-01T00:00:00.000Z"]);
  } finally { store.close(); }
  const initialRows = storedRows();
  assert(initialRows[0]?.some((row) => row !== null && typeof row === "object" && "name" in row && row.name === "service"));
  const head = observe([git, "rev-parse", "HEAD"], 0).stdout;
  for (let rewrite = 0; rewrite < 2; rewrite++) {
    assertIndexed();
    assert.deepEqual(storedRows(), initialRows);
    assert.equal(observe([git, "rev-parse", "HEAD"], 0).stdout, head);
  }
  const rewritten = readFileSync(database);
  for (const [command, code] of [["status", 0], ["index-health", 2]] as const) {
    assert.deepEqual(JSON.parse(runNative(command, code).stdout), JSON.parse(referenceRead(command, code).stdout));
  }
  assertRecordRefusal();
  assert.deepEqual(readFileSync(database), rewritten);
  assert.deepEqual(readdirSync(workspace).sort(), ["config.json", "semctx.db"]);
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
