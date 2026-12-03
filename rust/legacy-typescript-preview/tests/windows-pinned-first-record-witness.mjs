import assert from "node:assert/strict";
import { Database } from "bun:sqlite";
import { spawnSync, which } from "bun";
import { createHash } from "node:crypto";
import { copyFileSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";

const [binary, checkout, ...extra] = process.argv.slice(2);
assert(binary && checkout && extra.length === 0, "expected <semctx> <pinned public Git checkout>");
assert.equal(process.versions.bun, "1.4.3");
const windows = process.platform === "win32" && process.arch === "x64";
assert(windows || process.platform === "darwin" && process.arch === "arm64", "expected Windows x64 or the macOS ARM64 model");
const sha = "b8a501d57f4008d5f15e623e59d5b51d08a0d4a5";
const tree = "b799d5763541486842d87c863adc466c5e709863";
const blob = "40bf68d009ccc7660c41084f372b3f08eb9176cb";
const source = "hello-world.ts";
const native = realpathSync.native(binary);
const upstream = realpathSync.native(checkout);
const repo = resolve(import.meta.dir, "../../..");
const git = which("git");
const hostPath = Object.entries(process.env).find(([name]) => name.toUpperCase() === "PATH")?.[1];
assert(git && hostPath);
const scratch = realpathSync.native(mkdtempSync(join(tmpdir(), "semctx-ts-pinned-record-")));
const fixture = join(scratch, "hello-typescript");
const workspace = join(fixture, ".semctx");
const database = join(workspace, "semctx.db");
const state = join(workspace, "verification-state.json");
const gitConfig = join(scratch, "empty.gitconfig");
const gitPath = windows ? dirname(git) : join(scratch, "git-only");
const env = Object.fromEntries(Object.entries(process.env)
  .filter(([name]) => !/^(?:GIT$|GIT_|GCM_|PATH$|SEMCTX_)/iu.test(name)));
Object.assign(env, { PATH: gitPath, GIT_CONFIG_GLOBAL: gitConfig, GIT_CONFIG_NOSYSTEM: "1",
  GIT_OPTIONAL_LOCKS: "0", NO_COLOR: "1", BUN_RUNTIME_TRANSPILER_CACHE_PATH: "0" });

function run(argv, cwd = fixture, environment = env) {
  const result = spawnSync(argv, { cwd, env: environment, timeout: 45_000 });
  return { code: result.exitCode, out: result.stdout.toString(), err: result.stderr.toString() };
}

function invokeGit(cwd, ...args) {
  const result = run([git, "-c", "core.autocrlf=false", "-c", "maintenance.auto=false", ...args],
    cwd, { ...env, PATH: hostPath });
  assert.equal(result.code, 0, `fixture git ${args[0]} exited ${result.code}: ${result.err || result.out || "no output"}`);
  return result.out;
}

function inventory() {
  return readdirSync(fixture, { recursive: true }).sort().map(name => {
    const path = join(fixture, name);
    const stat = lstatSync(path, { bigint: true });
    assert(stat.isFile() || stat.isDirectory(), name);
    return [name.replaceAll("\\", "/"), stat.mtimeNs.toString(), stat.isFile()
      ? createHash("sha256").update(readFileSync(path)).digest("hex") : null];
  });
}

function nonPublicationFiles() {
  return inventory().filter(([name]) => ![".semctx", ".semctx/semctx.db", ".semctx/verification-state.json"].includes(name));
}

function readIndex(path) {
  const db = new Database(path, { readonly: true });
  try {
    const tables = ["claims", "context_packs", "edges", "evidence", "meta", "nodes", "task_frames"];
    assert.deepEqual(db.query("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name").all().map(row => row.name), tables);
    return Object.fromEntries(tables.map(table => [table, db.query(`SELECT * FROM ${table} ORDER BY 1`).all()]));
  } finally { db.close(); }
}

try {
  if (!windows) {
    mkdirSync(gitPath);
    symlinkSync(git, join(gitPath, "git"));
  }
  writeFileSync(gitConfig, "");
  for (const runtime of ["bun", "node"]) assert.equal(which(runtime, { PATH: gitPath }), null);
  invokeGit(scratch, "clone", "--no-local", "--no-checkout", "--", upstream, fixture);
  invokeGit(fixture, "checkout", "--detach", sha);
  assert.equal(invokeGit(fixture, "rev-parse", "HEAD").trim(), sha);
  assert.equal(invokeGit(fixture, "rev-parse", "HEAD^{tree}").trim(), tree);
  assert.equal(invokeGit(fixture, "rev-parse", "--is-shallow-repository").trim(), "false");
  assert.equal(invokeGit(fixture, "ls-tree", "-r", "-z", "HEAD"), `100644 blob ${blob}\t${source}\0`);
  assert.equal(invokeGit(fixture, "hash-object", "--no-filters", source).trim(), blob);
  assert.deepEqual(readdirSync(fixture).sort(), [".git", source]);
  writeFileSync(join(fixture, ".git/info/exclude"), ".semctx/\n");
  mkdirSync(workspace);
  copyFileSync(join(repo, "rust/app-cases/status-configured-but-unindexed.in/fixture-repo/.semctx/config.json"), join(workspace, "config.json"));
  assert.equal(invokeGit(fixture, "status", "--porcelain", "--untracked-files=all"), "");
  assert.deepEqual(readdirSync(workspace), ["config.json"]);

  const referenceCli = [process.execPath, join(repo, "apps/cli/src/index.ts")];
  const preview = ["--legacy-typescript-index-preview"];
  const statusFlags = ["status", "--json", ...preview, ...(windows ? ["--legacy-typescript-prior-preview"] : [])];
  const reference = run([...referenceCli, "index", "--record", "--json"]);
  assert.equal(reference.code, 0, reference.err);
  assert.equal(reference.err, "");
  const referenceReport = JSON.parse(reference.out);
  const referenceStatus = run([...referenceCli, "status", "--json"]);
  assert.equal(referenceStatus.code, 0, referenceStatus.err);
  const referenceDatabase = join(scratch, "reference.db");
  const referenceState = join(scratch, "reference-state.json");
  renameSync(database, referenceDatabase);
  renameSync(state, referenceState);
  const before = nonPublicationFiles();
  assert.deepEqual(readdirSync(workspace), ["config.json"]);

  const argv = [native, "index", "--record", "--json", ...preview, "--legacy-typescript-record-preview"];
  const actual = run(argv);
  assert.equal(actual.code, reference.code, actual.err);
  assert.equal(actual.err, reference.err);
  const report = JSON.parse(actual.out);
  assert.equal(report.claims, 0);
  assert.equal(report.verification.recorded, true);
  assert.equal(report.verification.report.verdict, "PASS");
  assert.deepEqual(report.verification.report.unknowns, ["No changes detected in the diff."]);
  const seal = report.freshnessSeal;
  const oldSeal = referenceReport.freshnessSeal;
  const normalize = raw => ["indexedAt", "planeAIndexSnapshotHash", "sealHash"].reduce((value, key) => {
    assert.equal(typeof seal[key], "string");
    assert.equal(typeof oldSeal[key], "string");
    return value.replaceAll(seal[key], oldSeal[key]);
  }, raw);
  assert(Date.parse(seal.indexedAt) >= Date.parse(oldSeal.indexedAt));
  assert.equal(normalize(actual.out), reference.out);
  const expectedRows = readIndex(referenceDatabase);
  const actualRows = readIndex(database);
  assert.equal(actualRows.meta.length, 10);
  actualRows.meta = actualRows.meta.map(({ key, value }) => ({ key, value: normalize(value) }));
  assert.deepEqual(actualRows, expectedRows);
  const evidence = readFileSync(state, "utf8");
  assert.equal(JSON.parse(evidence).version, 3);
  assert.equal(JSON.parse(evidence).headCommit, sha);
  assert.equal(JSON.parse(evidence).recordedAt, seal.indexedAt);
  assert.equal(normalize(evidence), readFileSync(referenceState, "utf8"));
  assert.deepEqual(nonPublicationFiles(), before);
  assert.deepEqual(readdirSync(workspace).sort(), ["config.json", "semctx.db", "verification-state.json"]);

  const published = inventory();
  const status = run([native, ...statusFlags]);
  assert.equal(status.code, referenceStatus.code, status.err);
  assert.equal(status.err, referenceStatus.err);
  assert.equal(normalize(status.out), referenceStatus.out);
  assert.equal(JSON.parse(status.out).verdict, "FRESH");
  const retry = run(argv);
  assert.equal(retry.code, 1, retry.err);
  assert.equal(retry.out, "");
  assert.match(retry.err, /LEGACY_TYPESCRIPT_INDEX_PREVIEW_REFUSED/u);
  assert.deepEqual(inventory(), published);
  console.log(`${windows ? "Windows x64" : "macOS ARM64 companion"}: public pinned hello-world.ts first Rust --record agrees with Bun on report, seven SQLite tables, ten metadata values and v3; FRESH reader and repeated record refusal preserve bytes`);
} finally {
  rmSync(scratch, { recursive: true, force: true });
}
